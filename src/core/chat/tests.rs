// 样本行取自 CLI 2.1.332 的真实输出，路径和 id 换成了短的假值
use super::{
    AgentState, Agents, BackgroundTasks, ChatEvent, Decision, Image, Shell, Shells, answer_message,
    events, log::Log, pending_request, shell_output, transcript, user_message,
};
use crate::workflow::overseer;
use serde_json::{Value, json};

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

const PERMISSION: &str = r#"{"type":"control_request","request_id":"req-1","request":{"subtype":"can_use_tool","tool_name":"Write","display_name":"Write","input":{"file_path":"/work/hello.txt","content":"hi."},"description":"hello.txt","permission_suggestions":[{"type":"setMode","mode":"acceptEdits","destination":"session"}],"tool_use_id":"toolu_1"}}"#;

#[test]
fn a_session_start_reports_its_id_and_model() {
    let line = r#"{"type":"system","subtype":"init","session_id":"s-1","model":"claude-haiku-4-5","cwd":"/work","permissionMode":"default"}"#;
    assert_eq!(
        events(&parse(line)),
        [ChatEvent::Started {
            session: "s-1".into(),
            model: "claude-haiku-4-5".into(),
            mode: "default".into(),
        }]
    );
}

#[test]
fn only_text_pieces_stream_and_thinking_or_tool_input_pieces_are_hidden() {
    let text = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"done"}},"parent_tool_use_id":null}"#;
    let thinking = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":""}},"parent_tool_use_id":null}"#;
    let tool_input = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":""}},"parent_tool_use_id":null}"#;
    assert_eq!(
        events(&parse(text)),
        [ChatEvent::TextDelta {
            text: "done".into()
        }]
    );
    assert!(events(&parse(thinking)).is_empty());
    assert!(events(&parse(tool_input)).is_empty());
}

#[test]
fn a_finished_reply_shows_its_text_and_tool_calls_but_not_its_thinking() {
    let line = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"","signature":"x"},{"type":"text","text":"好的"},{"type":"tool_use","id":"toolu_1","name":"Write","input":{"file_path":"/work/hello.txt"}}]},"parent_tool_use_id":null}"#;
    assert_eq!(
        events(&parse(line)),
        [
            ChatEvent::Text {
                text: "好的".into()
            },
            ChatEvent::ToolUse {
                id: "toolu_1".into(),
                name: "Write".into(),
                input: json!({ "file_path": "/work/hello.txt" }),
            },
        ]
    );
}

#[test]
fn tool_results_arrive_as_strings_or_text_parts() {
    let plain = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"File created successfully"}]},"parent_tool_use_id":null}"#;
    let parts = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_2","type":"tool_result","is_error":true,"content":[{"type":"text","text":"a"},{"type":"image"},{"type":"text","text":"b"}]}]},"parent_tool_use_id":null}"#;
    assert_eq!(
        events(&parse(plain)),
        [ChatEvent::ToolResult {
            id: "toolu_1".into(),
            error: false,
            text: "File created successfully".into(),
            patch: Value::Null,
        }]
    );
    assert_eq!(
        events(&parse(parts)),
        [ChatEvent::ToolResult {
            id: "toolu_2".into(),
            error: true,
            text: "a\nb".into(),
            patch: Value::Null,
        }]
    );
}

#[test]
fn messages_inside_a_sub_agent_are_not_shown() {
    let line = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"inner"}]},"parent_tool_use_id":"toolu_task"}"#;
    assert!(events(&parse(line)).is_empty());
}

#[test]
fn a_permission_request_says_which_tool_and_whether_it_can_be_remembered() {
    assert_eq!(
        events(&parse(PERMISSION)),
        [ChatEvent::Permission {
            request: "req-1".into(),
            tool_use: "toolu_1".into(),
            tool: "Write".into(),
            description: "hello.txt".into(),
            input: json!({ "file_path": "/work/hello.txt", "content": "hi." }),
            can_remember: true,
        }]
    );
}

#[test]
fn a_withdrawn_permission_request_is_reported() {
    let line = r#"{"type":"control_cancel_request","request_id":"req-1"}"#;
    assert_eq!(
        events(&parse(line)),
        [ChatEvent::PermissionCancelled {
            request: "req-1".into()
        }]
    );
}

#[test]
fn answers_send_back_the_input_and_only_remembering_sends_the_suggestions() {
    let (request, pending) = pending_request(&parse(PERMISSION)).unwrap();
    assert_eq!(request, "req-1");
    let input = json!({ "file_path": "/work/hello.txt", "content": "hi." });
    let response =
        |decision| answer_message(&request, decision, &pending, None)["response"].clone();
    assert_eq!(
        response(Decision::Allow),
        json!({ "subtype": "success", "request_id": "req-1", "response": { "behavior": "allow", "updatedInput": input } })
    );
    assert_eq!(
        response(Decision::AllowForSession)["response"]["updatedPermissions"],
        json!([{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }])
    );
    assert_eq!(response(Decision::Deny)["response"]["behavior"], "deny");
}

#[test]
fn remembering_a_command_lasts_only_for_this_conversation() {
    let line = r#"{"type":"control_request","request_id":"req-2","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"npm test"},"permission_suggestions":[{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"npm test"}],"behavior":"allow","destination":"localSettings"},{"type":"addDirectories","directories":["/work"],"destination":"localSettings"}]}}"#;
    let (request, pending) = pending_request(&parse(line)).unwrap();
    let message = answer_message(&request, Decision::AllowForSession, &pending, None);
    let updates = &message["response"]["response"]["updatedPermissions"];
    assert_eq!(updates.as_array().unwrap().len(), 2);
    for update in updates.as_array().unwrap() {
        assert_eq!(update["destination"], "session");
    }
    assert_eq!(updates[0]["rules"][0]["ruleContent"], "npm test");
}

#[test]
fn a_turn_ends_ok_interrupted_or_with_the_error_text() {
    let ok = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","terminal_reason":"completed"}"#;
    let interrupted = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming"}"#;
    let failed = r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login"}"#;
    assert_eq!(
        events(&parse(ok)),
        [ChatEvent::TurnEnd {
            ok: true,
            interrupted: false,
            message: None
        }]
    );
    assert_eq!(
        events(&parse(interrupted)),
        [ChatEvent::TurnEnd {
            ok: false,
            interrupted: true,
            message: None
        }]
    );
    assert_eq!(
        events(&parse(failed)),
        [ChatEvent::TurnEnd {
            ok: false,
            interrupted: false,
            message: Some("Not logged in · Please run /login".into()),
        }]
    );
}

#[test]
fn a_sent_message_is_one_user_line() {
    assert_eq!(
        user_message("你好", &[]),
        json!({ "type": "user", "message": { "role": "user", "content": "你好" } })
    );
}

#[test]
fn events_reach_the_interface_with_camel_case_fields() {
    let event = ChatEvent::Permission {
        request: "r".into(),
        tool_use: "t".into(),
        tool: "Bash".into(),
        description: String::new(),
        input: json!({}),
        can_remember: false,
    };
    let value = serde_json::to_value(event).unwrap();
    assert_eq!(value["kind"], "permission");
    assert_eq!(value["canRemember"], false);
}

#[test]
fn long_tool_results_are_cut_without_splitting_a_character() {
    let long = "字".repeat(super::RESULT_KEEP + 10);
    let clipped = super::result_text(&json!(long));
    assert_eq!(clipped.chars().count(), super::RESULT_KEEP + 1);
    assert!(clipped.ends_with('…'));
}

#[test]
fn a_saved_conversation_becomes_questions_answers_and_tool_cards() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s-1.jsonl");
    let lines = [
        r#"{"type":"queue-operation","operation":"enqueue","sessionId":"s-1","content":"写个文件"}"#,
        r#"{"type":"user","sessionId":"s-1","isSidechain":false,"message":{"role":"user","content":"写个文件"}}"#,
        r#"{"type":"user","sessionId":"s-1","isMeta":true,"message":{"role":"user","content":"系统插入的提醒"}}"#,
        r#"{"type":"user","sessionId":"s-1","message":{"role":"user","content":"<command-name>/clear</command-name>"}}"#,
        r#"{"type":"assistant","sessionId":"s-1","message":{"role":"assistant","content":[{"type":"thinking","thinking":"…"}]}}"#,
        r#"{"type":"assistant","sessionId":"s-1","message":{"role":"assistant","content":[{"type":"text","text":"好的"}]}}"#,
        r#"{"type":"assistant","sessionId":"s-1","message":{"role":"assistant","content":[{"type":"text","text":"马上写"}]}}"#,
        r#"{"type":"assistant","sessionId":"s-1","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"Write","input":{"file_path":"/work/a.txt"}}]}}"#,
        r#"{"type":"user","sessionId":"s-1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"File created"}]}}"#,
        r#"{"type":"assistant","sessionId":"s-1","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"子 Agent 的话"}]}}"#,
        r#"{"type":"assistant","sessionId":"other","message":{"role":"assistant","content":[{"type":"text","text":"别的会话"}]}}"#,
        r#"{"type":"user","sessionId":"s-1","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#,
        r#"{"type":"user","sessionId":"s-1","isCompactSummary":true,"message":{"role":"user","content":"This session is being continued from a previous conversation"}}"#,
        r#"{"type":"user","sessionId":"s-1","message":{"role":"user","content":"<bash-input>ls</bash-input>"}}"#,
        "not json",
    ];
    let saved = lines.join("\n") + "\n";
    let bytes = saved.len() as u64;
    // 启动之后追加的内容会作为事件出现，不能再从记录里读一遍
    let later =
        r#"{"type":"user","sessionId":"s-1","message":{"role":"user","content":"后来的话"}}"#;
    std::fs::write(&path, saved + later).unwrap();
    assert_eq!(
        transcript::read(&path, "s-1", bytes).unwrap(),
        [
            transcript::Entry::User {
                text: "写个文件".into(),
                images: vec![]
            },
            transcript::Entry::Thinking { text: "…".into() },
            transcript::Entry::Assistant {
                text: "好的\n\n马上写".into()
            },
            transcript::Entry::Tool {
                id: "toolu_1".into(),
                name: "Write".into(),
                input: json!({ "file_path": "/work/a.txt" }),
                result: Some("File created".into()),
                error: false,
                patch: Value::Null,
            },
            transcript::Entry::Interrupted,
        ]
    );
}

#[test]
fn a_message_with_a_picture_sends_the_picture_before_the_text() {
    let image = Image {
        media_type: "image/png".into(),
        data: "AAAA".into(),
    };
    assert_eq!(
        user_message("看图", &[image])["message"]["content"],
        json!([
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } },
            { "type": "text", "text": "看图" },
        ])
    );
}

#[test]
fn a_replay_keeps_the_finished_text_and_the_pieces_of_an_interrupted_one() {
    let mut log = Log::default();
    let piece = |text: &str| ChatEvent::TextDelta { text: text.into() };
    log.push(&piece("好"));
    log.push(&piece("的"));
    log.push(&ChatEvent::Text {
        text: "好的".into(),
    });
    log.push(&piece("没说完"));
    log.push(&ChatEvent::TurnEnd {
        ok: false,
        interrupted: true,
        message: None,
    });
    log.push(&ChatEvent::Text {
        text: "下一轮".into(),
    });
    let replay = String::from_utf8(log.replay()).unwrap();
    let lines: Vec<Value> = replay.lines().map(parse).collect();
    let shown: Vec<_> = lines
        .iter()
        .map(|line| {
            (
                line["seq"].as_u64().unwrap(),
                line["text"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(shown, [(2, "好的"), (3, "没说完"), (4, ""), (5, "下一轮")]);
}

#[test]
fn context_use_is_measured_against_the_point_where_claude_compacts() {
    let usage = |body: Value| {
        events(
            &json!({"type":"control_response","response":{"subtype":"success","request_id":"fay-context-3","response":body}}),
        )
    };
    assert_eq!(
        usage(
            json!({"totalTokens":274000,"rawMaxTokens":400000,"autoCompactThreshold":367000,"isAutoCompactEnabled":true})
        ),
        [ChatEvent::Usage {
            used: 274000,
            window: 367000,
            auto_compact: true
        }]
    );
    assert_eq!(
        usage(json!({"totalTokens":274000,"rawMaxTokens":1000000,"isAutoCompactEnabled":false})),
        [ChatEvent::Usage {
            used: 274000,
            window: 1000000,
            auto_compact: false
        }]
    );
    let old = json!({"type":"control_response","response":{"subtype":"error","request_id":"fay-context-3","error":"Unsupported control request subtype"}});
    assert_eq!(events(&old), []);
}

#[test]
fn a_model_change_reply_does_not_touch_the_permission_mode() {
    let model = r#"{"type":"control_response","response":{"subtype":"success","request_id":"fay-model-3","response":{"model":"claude-haiku-4-5"}}}"#;
    assert_eq!(events(&parse(model)), []);
    let mode = r#"{"type":"control_response","response":{"subtype":"success","request_id":"fay-mode-4","response":{"mode":"plan"}}}"#;
    assert_eq!(
        events(&parse(mode)),
        [ChatEvent::Mode {
            mode: "plan".into()
        }]
    );
}

#[test]
fn messages_the_system_wraps_in_tags_show_what_the_user_would_recognize() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s-1.jsonl");
    let user = |content: &str| json!({"type":"user","sessionId":"s-1","message":{"role":"user","content":content}});
    let queued = |prompt: Value, meta: bool| json!({"type":"attachment","sessionId":"s-1","attachment":{"type":"queued_command","prompt":prompt,"isMeta":meta}});
    let task = "<task-notification>\n<task-id>a1</task-id>\n<status>stopped</status>\n<summary>Background agent \"Review\" stopped</summary>\n<note>…</note>\n</task-notification>";
    let saved = [
        user(task),
        queued(task.into(), false),
        queued("顺便改下标题".into(), false),
        queued(json!([{"type":"text","text":"看图"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}}]), false),
        queued("<agent-message>子 Agent 交回的报告</agent-message>".into(), true),
        user("\n\n<pasted_content id=\"c742\">\n第一行\n第二行\n</pasted_content id=\"c742\">\n\n帮我看看"),
        user("<command-message>work-report</command-message>\n<command-name>/work-report</command-name>\n<command-args>写下日报</command-args>"),
        user(&format!("{}\n目标：上线", overseer::WAKE)),
        user("<command-name>/model</command-name>\n<command-message>model</command-message>\n<command-args></command-args>"),
    ]
    .map(|line| line.to_string())
    .join("\n");
    std::fs::write(&path, &saved).unwrap();
    let said = |text: &str| transcript::Entry::User {
        text: text.into(),
        images: vec![],
    };
    let stopped = || transcript::Entry::Task {
        text: "Background agent \"Review\" stopped".into(),
    };
    assert_eq!(
        transcript::read(&path, "s-1", saved.len() as u64).unwrap(),
        [
            stopped(),
            stopped(),
            said("顺便改下标题"),
            transcript::Entry::User {
                text: "看图".into(),
                images: vec![Image {
                    media_type: "image/png".into(),
                    data: "AAAA".into(),
                }],
            },
            said("第一行\n第二行\n\n帮我看看"),
            said("/work-report 写下日报"),
            transcript::Entry::Wake {
                text: format!("{}\n目标：上线", overseer::WAKE),
            },
        ]
    );
}

#[test]
fn only_background_tasks_of_the_main_conversation_report_completion() {
    let mut tasks = BackgroundTasks::default();
    let shown: Vec<_> = [
        r#"{"type":"system","subtype":"task_started","task_id":"f1","is_backgrounded":false}"#,
        r#"{"type":"system","subtype":"task_notification","task_id":"f1","output_file":"","summary":"sleep 6; echo main"}"#,
        r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","description":"等四秒"},{"task_id":"a1","description":"查一下","task_type":"local_agent"},{"task_id":"s1","description":"子任务","parent_task_id":"a1"}]}"#,
        r#"{"type":"system","subtype":"task_notification","task_id":"s1","owned_by_subagent":true,"summary":"Background command \"子任务\" completed (exit code 0)"}"#,
        r#"{"type":"system","subtype":"task_notification","task_id":"b1","summary":"Background command \"等四秒\" completed (exit code 0)"}"#,
        r#"{"type":"system","subtype":"task_notification","task_id":"a1","status":"completed","summary":"This agent's report was delivered to you as a message"}"#,
    ]
    .iter()
    .filter_map(|line| tasks.notice(&parse(line)))
    .collect();
    assert_eq!(
        shown,
        [
            ChatEvent::Task {
                text: "Background command \"等四秒\" completed (exit code 0)".into()
            },
            ChatEvent::Task {
                text: "Agent \"查一下\" finished".into()
            },
        ]
    );
}

#[test]
fn a_sub_agent_reports_each_step_and_its_conclusion_but_commands_do_not() {
    let mut agents = Agents::default();
    let shown: Vec<_> = [
        r#"{"type":"system","subtype":"task_started","task_id":"a1","tool_use_id":"toolu_1","description":"查一下","task_type":"local_agent"}"#,
        r#"{"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"toolu_2","description":"sleep 5","task_type":"local_bash"}"#,
        r#"{"type":"assistant","parent_tool_use_id":"toolu_1","message":{"content":[{"type":"text","text":"先看看"},{"type":"tool_use","id":"toolu_3","name":"Bash","input":{"command":"ls","timeout":5}}]}}"#,
        r#"{"type":"user","parent_tool_use_id":"toolu_1","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_3","content":"x","is_error":true}]}}"#,
        r#"{"type":"system","subtype":"task_notification","task_id":"b1","tool_use_id":"toolu_2","status":"completed","summary":"sleep 5"}"#,
        r###"{"type":"assistant","parent_tool_use_id":"toolu_1","message":{"content":[{"type":"tool_use","id":"toolu_4","name":"SubagentHandback","input":{"message":"\n查完了：\n## **3 处**差距\n\n细节"}}]}}"###,
        r#"{"type":"system","subtype":"task_notification","task_id":"a1","tool_use_id":"toolu_1","status":"completed","summary":"查一下","usage":{"tool_uses":1,"duration_ms":2607,"total_tokens":900}}"#,
    ]
    .iter()
    .flat_map(|line| agents.observe(&parse(line)))
    .map(|mut event| {
        if let ChatEvent::Agent { started_ms, ms, state, .. } = &mut event {
            assert!(*started_ms > 0);
            *started_ms = 0;
            if *state == AgentState::Running {
                *ms = 0;
            }
        }
        event
    })
    .collect();
    let agent = |state, ms, tools, tokens, result: &str| ChatEvent::Agent {
        id: "toolu_1".into(),
        task: "a1".into(),
        state,
        started_ms: 0,
        ms,
        tools,
        tokens,
        result: result.into(),
    };
    assert_eq!(
        shown,
        [
            agent(AgentState::Running, 0, 0, 0, ""),
            ChatEvent::AgentStep {
                agent: "toolu_1".into(),
                id: "toolu_3".into(),
                name: "Bash".into(),
                input: json!({ "command": "ls" }),
            },
            ChatEvent::AgentStepEnd {
                agent: "toolu_1".into(),
                id: "toolu_3".into(),
                error: true,
            },
            agent(AgentState::Completed, 2607, 1, 900, "3 处差距"),
        ]
    );
}

#[test]
fn a_stopped_background_task_says_it_was_stopped() {
    let mut tasks = BackgroundTasks::default();
    tasks.notice(&parse(r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"a1","description":"查一下","task_type":"local_agent"},{"task_id":"b1","description":"跑服务","task_type":"local_bash"}]}"#));
    let mut stop = |id: &str, summary: &str| {
        tasks.notice(&json!({"type":"system","subtype":"task_notification","task_id":id,"status":"stopped","summary":summary}))
    };
    assert_eq!(
        stop("a1", "查一下"),
        Some(ChatEvent::Task {
            text: "Agent \"查一下\" was stopped".into()
        })
    );
    assert_eq!(
        stop("b1", "跑服务"),
        Some(ChatEvent::Task {
            text: "Background command \"跑服务\" was stopped".into()
        })
    );
}

#[test]
fn a_sub_agent_conversation_is_found_by_the_tool_call_that_started_it() {
    let root = tempfile::tempdir().unwrap();
    let transcript = root.path().join("s-1.jsonl");
    let folder = root.path().join("s-1/subagents");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&transcript, "").unwrap();
    for (name, tool) in [("agent-a", "toolu_other"), ("agent-b", "toolu_1")] {
        std::fs::write(
            folder.join(format!("{name}.meta.json")),
            json!({ "toolUseId": tool }).to_string(),
        )
        .unwrap();
        let lines = [
            json!({"type":"user","sessionId":"s-1","isSidechain":true,"message":{"content":format!("任务 {tool}")}}),
            json!({"type":"user","sessionId":"s-1","isSidechain":true,"isMeta":true,"message":{"content":"<system-reminder>"}}),
            json!({"type":"assistant","sessionId":"s-1","isSidechain":true,"message":{"content":[{"type":"tool_use","id":"toolu_9","name":"SubagentHandback","input":{"message":"查完了"}}]}}),
        ];
        // 最后一行还没写完
        let saved = lines.map(|line| format!("{line}\n")).concat() + "{\"type\":";
        std::fs::write(folder.join(format!("{name}.jsonl")), saved).unwrap();
    }
    let files = [transcript];
    assert_eq!(
        transcript::read_agent(&files, "toolu_1").unwrap(),
        [
            transcript::Entry::User {
                text: "任务 toolu_1".into(),
                images: vec![],
            },
            transcript::Entry::Assistant {
                text: "查完了".into()
            },
        ]
    );
    assert_eq!(transcript::read_agent(&files, "toolu_none").unwrap(), []);
}

#[test]
fn running_shells_are_listed_with_where_their_output_goes_until_they_end() {
    let mut shells = Shells::default();
    let list = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"数数","start_time":5},{"task_id":"a1","task_type":"local_agent","description":"查一下","start_time":6}]}"#;
    let shown: Vec<_> = [
        list,
        r#"{"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"toolu_1"}"#,
        r#"{"type":"user","tool_use_result":{"backgroundTaskId":"b1","backgroundOutputPath":"/tmp/b1.output"}}"#,
        // 没有变化时不重复发，已经知道的输出位置也不能丢
        list,
        r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#,
    ]
    .iter()
    .filter_map(|line| shells.changed(&parse(line)))
    .collect();
    let shell = |tool: &str, output: Option<&str>| ChatEvent::Shells {
        running: vec![Shell {
            id: "b1".into(),
            tool_use: tool.into(),
            description: "数数".into(),
            started_ms: 5,
            output: output.map(Into::into),
        }],
    };
    assert_eq!(
        shown,
        [
            shell("", None),
            shell("toolu_1", None),
            shell("toolu_1", Some("/tmp/b1.output")),
            ChatEvent::Shells { running: vec![] },
        ]
    );
    let mut log = Log::default();
    log.push(&shown[2]);
    log.push(&ChatEvent::Text {
        text: "\"shells\"".into(),
    });
    assert_eq!(
        log.shells()[0].output.as_deref(),
        Some("/tmp/b1.output".as_ref())
    );
    log.push(&shown[3]);
    assert!(log.shells().is_empty());
}

#[test]
fn a_long_shell_output_shows_its_last_whole_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b1.output");
    assert_eq!(shell_output(&path).unwrap(), "");
    std::fs::write(&path, "一\n二").unwrap();
    assert_eq!(shell_output(&path).unwrap(), "一\n二");
    let lines: String = (0..5000).map(|n| format!("第 {n} 行\n")).collect();
    std::fs::write(&path, lines).unwrap();
    let shown = shell_output(&path).unwrap();
    assert!(shown.starts_with("第 ") && shown.ends_with("第 4999 行\n") && shown.len() <= 16_000);
}

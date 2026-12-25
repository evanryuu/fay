//! 总管：Fay 里固定的一个角色，有自己的页面，背后是一个专用会话；目标没达成之前后台服务反复叫醒它，让它查看和推进其他会话
use crate::{agent::Event, daemon::Phase, session::task::Task, storage::store::Store};
use serde::{Deserialize, Serialize};

/// 没有会话停下来时，也隔这么久叫醒一次
pub const CHECK_MS: i64 = 20 * 60 * 1000;
/// 两次叫醒至少隔这么久，几个会话前后脚停下来时合成一次
pub const GAP_MS: i64 = 60 * 1000;
pub const MAX_WAKES: u32 = 100;
pub const MAX_MS: i64 = 24 * 60 * 60 * 1000;
/// 总管连续这么多次报告没有进展就停下来找用户
pub const MAX_STUCK: u32 = 3;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Active,
    Paused,
    /// 要用户决定，或者到了上限
    Blocked,
    Done,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Overseer {
    pub task_id: String,
    pub goal: String,
    pub acceptance: String,
    pub state: State,
    /// 最近一次报告的结论，或者停下来的原因
    pub note: String,
    pub started_ms: i64,
    pub last_wake_ms: i64,
    pub wakes: u32,
    pub stuck: u32,
    /// 总管页上的动态，旧的在前
    #[serde(default)]
    pub history: Vec<Moment>,
}

/// 动态里最多留这么多条
const REMEMBER: usize = 100;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Moment {
    pub at_ms: i64,
    pub kind: MomentKind,
    pub text: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MomentKind {
    /// 用户定了目标
    Goal,
    /// 用户在总管页上说的话
    User,
    /// 总管对用户的回答
    Reply,
    Progressed,
    Waiting,
    Stuck,
    Blocked,
    Done,
}

/// 总管每次看完之后报告的结论
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Progressed,
    Waiting,
    Stuck,
    Blocked,
    Done,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Wake {
    Check,
    /// 到了上限，最后叫醒一次让它向用户汇报
    Limit(String),
}

impl Overseer {
    pub fn new(task_id: &str, goal: &str, acceptance: &str, now_ms: i64) -> Self {
        let mut overseer = Self {
            task_id: task_id.to_owned(),
            ..Self::default()
        };
        overseer.assign(goal, acceptance, now_ms);
        overseer
    }

    /// 换成新目标，动态留着
    pub fn assign(&mut self, goal: &str, acceptance: &str, now_ms: i64) {
        self.goal = goal.trim().to_owned();
        self.acceptance = acceptance.trim().to_owned();
        self.note.clear();
        self.resume(now_ms);
        self.remember(MomentKind::Goal, &self.goal.clone(), now_ms);
    }

    /// 还没有记下回答的那句话是什么时候说的；换了目标就不再等
    pub fn unanswered(&self) -> Option<i64> {
        self.history
            .iter()
            .rev()
            .find(|moment| {
                matches!(
                    moment.kind,
                    MomentKind::User | MomentKind::Reply | MomentKind::Goal
                )
            })
            .filter(|moment| moment.kind == MomentKind::User)
            .map(|moment| moment.at_ms)
    }

    pub fn remember(&mut self, kind: MomentKind, text: &str, now_ms: i64) {
        self.history.push(Moment {
            at_ms: now_ms,
            kind,
            text: text.trim().to_owned(),
        });
        let extra = self.history.len().saturating_sub(REMEMBER);
        self.history.drain(..extra);
    }

    pub fn active(&self) -> bool {
        self.state == State::Active
    }

    /// 用户点「继续」：上限重新算，马上叫醒一次
    pub fn resume(&mut self, now_ms: i64) {
        self.state = State::Active;
        self.started_ms = now_ms;
        self.last_wake_ms = 0;
        self.wakes = 0;
        self.stuck = 0;
    }

    pub fn due(&self, now_ms: i64, something_stopped: bool) -> Option<Wake> {
        if !self.active() {
            return None;
        }
        let since = now_ms - self.last_wake_ms;
        if since < GAP_MS || (since < CHECK_MS && !something_stopped) {
            return None;
        }
        if self.wakes >= MAX_WAKES {
            return Some(Wake::Limit(format!("已经叫醒 {MAX_WAKES} 次")));
        }
        if now_ms - self.started_ms >= MAX_MS {
            return Some(Wake::Limit(format!("已经跑了 {} 小时", MAX_MS / 3_600_000)));
        }
        Some(Wake::Check)
    }

    /// 叫醒的消息已经送进会话
    pub fn woken(&mut self, wake: &Wake, now_ms: i64) {
        self.last_wake_ms = now_ms;
        match wake {
            Wake::Check => self.wakes += 1,
            Wake::Limit(reason) => {
                self.state = State::Blocked;
                self.note = format!("{reason}，自动停下");
                self.remember(MomentKind::Blocked, &self.note.clone(), now_ms);
            }
        }
    }

    /// 暂停了，或者目标刚改过还没送到时不收：那是对旧目标的结论
    pub fn report(&mut self, verdict: Verdict, summary: &str, now_ms: i64) -> bool {
        if !self.active() || self.last_wake_ms == 0 {
            return false;
        }
        self.note = summary.trim().to_owned();
        match verdict {
            Verdict::Progressed => self.stuck = 0,
            Verdict::Waiting => {}
            Verdict::Stuck => {
                self.stuck += 1;
                if self.stuck >= MAX_STUCK {
                    self.state = State::Blocked;
                }
            }
            Verdict::Blocked => self.state = State::Blocked,
            Verdict::Done => self.state = State::Done,
        }
        let kind = match verdict {
            Verdict::Progressed => MomentKind::Progressed,
            Verdict::Waiting => MomentKind::Waiting,
            Verdict::Stuck => MomentKind::Stuck,
            Verdict::Blocked => MomentKind::Blocked,
            Verdict::Done => MomentKind::Done,
        };
        self.remember(kind, summary, now_ms);
        true
    }
}

/// 总管干活的步骤；每次叫醒都带上，会话压缩过上下文也不会忘
pub const GUIDE: &str = "每次醒来按这个顺序做：
1. 用 fay_sessions 看所有会话，挑出和目标有关的；无关的会话不要动。会话的 project 是它所在的项目，第一次碰某个项目时先用 fay_project 看它的说明和记忆。
2. 用 fay_read 看相关会话的最近回复。对方说做完了不算数，要自己去它的工作目录看 diff、跑测试，拿到证据再对照验收标准。
3. 还差什么就推进：给已有的会话用 fay_send 补一条具体指令，没有合适的会话就用 fay_spawn 派新任务，directory 传项目所在目录。fay_send 被拒绝时不要连续重试，等下次醒来再说。
4. 会话在等授权、没有在运行，或者需要用户拿主意时，不要替用户决定，记下来写进报告。
5. 最后调用一次 fay_oversee_report 报告结论，然后结束这一轮。不要用 fay_wait 或 sleep 干等，有会话停下来时 Fay 会叫醒你。
commit、push、发布、对外发消息，只有用户在目标里写明了才能做或让别的会话做。";

/// 送进总管会话的文字；`stopped` 是上次叫醒之后停下来的会话
pub fn wake_text(overseer: &Overseer, wake: &Wake, stopped: &[(String, String, Phase)]) -> String {
    let mut text = format!(
        "【总管】这是 Fay 自动发的，不是用户刚说的话。\n目标：{}\n验收标准：{}\n",
        overseer.goal, overseer.acceptance
    );
    if let Wake::Limit(reason) = wake {
        text.push_str(&format!(
            "{reason}，Fay 不会再叫醒你。不要再派任务，现在向用户汇报：已经完成什么、还差什么、需要用户做什么。"
        ));
        return text;
    }
    if !overseer.note.is_empty() {
        text.push_str(&format!("你上次的报告：{}\n", overseer.note));
    }
    if stopped.is_empty() {
        text.push_str("现在检查一遍进展。\n");
    } else {
        text.push_str("上次之后停下来的会话：\n");
        for (id, title, phase) in stopped {
            text.push_str(&format!("- 「{title}」 task_id={id}：{}\n", phase.label()));
        }
    }
    text.push_str(GUIDE);
    text
}

/// 总管发给其他会话的消息，写清不是用户本人说的
pub fn relay_text(text: &str) -> String {
    format!(
        "【总管】{}\n（这条来自 Fay 的总管，不是用户本人发的。commit、push、发布、对外发消息，除非用户在这个会话里同意过或者上面写明是用户目标的一部分，否则先问用户。）",
        text.trim()
    )
}

/// 总管每次醒来都会完成一轮，还在推进时不算需要用户看的结果；停下来的那一轮照常提醒
pub fn quiet_completion(store: &Store, task: &Task, event: &Event) -> bool {
    matches!(event, Event::Completed)
        && store
            .overseer(task.id())
            .ok()
            .flatten()
            .is_some_and(|overseer| overseer.active())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 10 * MAX_MS;

    fn overseer() -> Overseer {
        Overseer::new("lead", "上线", "测试全过", NOW)
    }

    #[test]
    fn a_new_overseer_starts_at_once_and_then_waits_for_a_stop_or_the_regular_check() {
        let mut lead = overseer();
        assert_eq!(lead.due(NOW, false), Some(Wake::Check));
        lead.woken(&Wake::Check, NOW);
        assert_eq!(lead.due(NOW + GAP_MS - 1, true), None);
        assert_eq!(lead.due(NOW + GAP_MS, true), Some(Wake::Check));
        assert_eq!(lead.due(NOW + CHECK_MS - 1, false), None);
        assert_eq!(lead.due(NOW + CHECK_MS, false), Some(Wake::Check));
    }

    #[test]
    fn it_stops_after_too_many_wakes_or_too_long_and_resuming_starts_the_limits_again() {
        let mut lead = overseer();
        lead.wakes = MAX_WAKES;
        let wake = lead.due(NOW, false).unwrap();
        assert!(matches!(wake, Wake::Limit(_)));
        assert!(wake_text(&lead, &wake, &[]).contains("向用户汇报"));
        lead.woken(&wake, NOW);
        assert_eq!(lead.state, State::Blocked);
        assert_eq!(lead.due(NOW + CHECK_MS, true), None);
        lead.resume(NOW + MAX_MS);
        assert_eq!(lead.due(NOW + MAX_MS, false), Some(Wake::Check));

        let long = overseer();
        assert!(matches!(
            long.due(NOW + MAX_MS, false),
            Some(Wake::Limit(_))
        ));
    }

    #[test]
    fn only_consecutive_reports_without_progress_stop_it() {
        let mut lead = overseer();
        assert!(
            !lead.report(Verdict::Done, "旧目标做完了", NOW),
            "a goal that has not been delivered yet cannot be finished"
        );
        lead.woken(&Wake::Check, NOW);
        lead.report(Verdict::Stuck, "一", NOW);
        lead.report(Verdict::Stuck, "二", NOW);
        lead.report(Verdict::Progressed, "动了", NOW);
        lead.report(Verdict::Stuck, "一", NOW);
        lead.report(Verdict::Waiting, "等子任务", NOW);
        lead.report(Verdict::Stuck, "二", NOW);
        assert!(lead.active());
        lead.report(Verdict::Stuck, "三", NOW);
        assert_eq!(lead.state, State::Blocked);
        assert_eq!(lead.note, "三");
    }

    #[test]
    fn a_new_goal_keeps_the_history_and_starts_over() {
        let mut lead = overseer();
        lead.woken(&Wake::Check, NOW);
        assert!(lead.report(Verdict::Done, "测试全过", NOW));
        lead.assign("修登录", "能登录", NOW + 1);
        assert!(lead.active() && lead.note.is_empty());
        assert_eq!(lead.due(NOW + 1, false), Some(Wake::Check));
        let kinds: Vec<MomentKind> = lead.history.iter().map(|moment| moment.kind).collect();
        assert_eq!(
            kinds,
            [MomentKind::Goal, MomentKind::Done, MomentKind::Goal]
        );
    }

    #[test]
    fn a_question_is_answered_even_when_a_report_comes_in_between() {
        let mut lead = overseer();
        assert_eq!(lead.unanswered(), None);
        lead.woken(&Wake::Check, NOW);
        lead.remember(MomentKind::User, "到哪了", NOW);
        assert!(lead.report(Verdict::Progressed, "写完了测试", NOW));
        assert_eq!(lead.unanswered(), Some(NOW));
        lead.remember(MomentKind::Reply, "还差两个用例", NOW);
        assert_eq!(lead.unanswered(), None);
    }
}

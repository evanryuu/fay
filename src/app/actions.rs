use gpui_kit::actions;

actions!(
    fay,
    [
        NewTask,
        SaveFile,
        Quit,
        QuitStoppingTasks,
        VoiceInput,
        SearchConversations,
        SearchFiles,
        CloseSearch,
        ExternalClaudeSync,
        CloseConversationTab,
        ReopenClosedConversationTab,
        NextConversationTab,
        PreviousConversationTab,
        FollowSystemAppearance,
        UseLightAppearance,
        UseDarkAppearance
    ]
);

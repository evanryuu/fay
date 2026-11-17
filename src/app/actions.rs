use gpui_kit::actions;

actions!(
    fay,
    [
        NewTask,
        SaveFile,
        Quit,
        QuitStoppingTasks,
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

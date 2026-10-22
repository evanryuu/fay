use gpui_kit::actions;

actions!(
    fay,
    [
        NewTask,
        SaveFile,
        Quit,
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

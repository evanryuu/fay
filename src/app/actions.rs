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
        NextConversationTab,
        PreviousConversationTab,
        FollowSystemAppearance,
        UseLightAppearance,
        UseDarkAppearance
    ]
);

use gpui_kit::actions;

actions!(
    fay,
    [
        NewTask,
        SaveFile,
        Quit,
        SearchConversations,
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

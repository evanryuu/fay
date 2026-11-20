use gpui_kit::*;

gpui_kit::assets::icon_assets!(
    AppIcons,
    [
        CirclePause,
        Clock,
        Circle,
        SunMoon,
        Archive,
        Pencil,
        ListTodo,
        Mic,
        Bell,
        Check,
        SquarePen,
        GitBranch
    ]
);

pub struct FayAssets;

impl AssetSource for FayAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = AppIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(AppIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::FayAssets;
    use gpui_kit::{AssetSource, assets::IconName};

    #[test]
    fn every_icon_fay_uses_is_bundled() {
        for icon in [
            IconName::CircleCheck,
            IconName::CirclePause,
            IconName::Clock,
            IconName::CircleX,
            IconName::LoaderCircle,
            IconName::Circle,
            IconName::Search,
            IconName::SunMoon,
            IconName::Archive,
            IconName::Pencil,
            IconName::SquareTerminal,
            IconName::PanelRight,
            IconName::Inbox,
            IconName::Copy,
            IconName::Square,
            IconName::Info,
            IconName::File,
            IconName::FolderOpen,
            IconName::FolderClosed,
            IconName::ChevronRight,
            IconName::ChevronDown,
            IconName::ListTodo,
            IconName::Mic,
            IconName::RefreshCw,
            IconName::Bell,
            IconName::Check,
            IconName::SquarePen,
            IconName::GitBranch,
            IconName::Settings2,
            IconName::Ellipsis,
            IconName::ArrowLeft,
            IconName::CircleAlert,
        ] {
            assert!(!FayAssets.load(&icon.path()).unwrap().unwrap().is_empty());
        }
    }
}

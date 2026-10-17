use gpui_kit::*;

gpui_kit::assets::icon_assets!(StatusIcons, [CirclePause, Clock, Circle]);

pub struct FayAssets;

impl AssetSource for FayAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = StatusIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(StatusIcons.list(path)?);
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
    fn every_conversation_status_icon_is_bundled_with_the_default_icons() {
        for icon in [
            IconName::CircleCheck,
            IconName::CirclePause,
            IconName::Clock,
            IconName::CircleX,
            IconName::LoaderCircle,
            IconName::Circle,
            IconName::Search,
        ] {
            assert!(!FayAssets.load(&icon.path()).unwrap().unwrap().is_empty());
        }
    }
}

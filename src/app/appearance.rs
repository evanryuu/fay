use gpui_kit::{
    App, Window,
    component::{Theme, ThemeMode},
};
use std::{fs, io, path::Path};

/// 默认浅色：以前固定是浅色，升级后不能让深色系统的用户突然变样
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    System,
    #[default]
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn load(data_root: &Path) -> Self {
        let saved = fs::read_to_string(data_root.join("appearance")).unwrap_or_default();
        Self::ALL
            .into_iter()
            .find(|appearance| appearance.key() == saved.trim())
            .unwrap_or_default()
    }

    pub fn save(self, data_root: &Path) -> io::Result<()> {
        fs::write(data_root.join("appearance"), self.key())
    }

    pub fn apply(self, window: Option<&mut Window>, cx: &mut App) {
        match self {
            Self::System => Theme::sync_system_appearance(window, cx),
            Self::Light => Theme::change(ThemeMode::Light, window, cx),
            Self::Dark => Theme::change(ThemeMode::Dark, window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Appearance;

    #[test]
    fn saved_appearance_survives_a_restart_and_unknown_files_fall_back_to_light() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Appearance::load(dir.path()), Appearance::Light);
        for appearance in Appearance::ALL {
            appearance.save(dir.path()).unwrap();
            assert_eq!(Appearance::load(dir.path()), appearance);
        }
        std::fs::write(dir.path().join("appearance"), "purple").unwrap();
        assert_eq!(Appearance::load(dir.path()), Appearance::Light);
    }
}

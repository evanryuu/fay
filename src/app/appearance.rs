use gpui_kit::{
    App, Window,
    component::{Theme, ThemeConfig, ThemeMode, ThemeRegistry},
};
use serde_json::Value;
use std::{fs, io, path::Path, rc::Rc};

/// 以组件库默认主题为底，只覆盖 theme.json 列出的颜色和圆角；要在第一次 apply 之前调用
pub fn install_theme(cx: &mut App) {
    let overrides = overrides();
    let registry = ThemeRegistry::global(cx);
    let light = merged(registry.default_light_theme(), &overrides["light"]);
    let dark = merged(registry.default_dark_theme(), &overrides["dark"]);
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
}

fn overrides() -> Value {
    serde_json::from_str(include_str!("theme.json")).expect("theme.json 不是合法的 JSON")
}

fn merged(base: &ThemeConfig, overrides: &Value) -> Rc<ThemeConfig> {
    let mut value = serde_json::to_value(base).expect("主题配置总能序列化");
    merge(&mut value, overrides);
    Rc::new(serde_json::from_value(value).expect("theme.json 的字段不符合组件库的主题格式"))
}

fn merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(target), Value::Object(patch)) => {
            for (key, value) in patch {
                merge(target.entry(key.clone()).or_insert(Value::Null), value);
            }
        }
        (target, patch) => *target = patch.clone(),
    }
}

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
    use super::{Appearance, merged, overrides};
    use gpui_kit::component::ThemeConfig;

    #[test]
    fn every_theme_override_names_a_field_the_component_library_reads() {
        let overrides = overrides();
        for mode in ["light", "dark"] {
            let config = merged(&ThemeConfig::default(), &overrides[mode]);
            let written = serde_json::to_value(&*config).unwrap();
            for (key, value) in overrides[mode]["colors"].as_object().unwrap() {
                assert_eq!(
                    &written["colors"][key], value,
                    "{mode} 主题的 {key} 没有生效"
                );
            }
            assert_eq!(written["radius"], overrides[mode]["radius"]);
        }
    }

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

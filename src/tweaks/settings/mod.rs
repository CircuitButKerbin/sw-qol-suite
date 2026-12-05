use serde::{Deserialize, Serialize};

use super::{Defaults, EditSection};

pub mod slider;
pub mod toggle;

pub trait SettingUntyped {
    fn render(&mut self, ui: &hudhook::imgui::Ui) -> anyhow::Result<()>;
    fn reset_to_default(&mut self) -> anyhow::Result<()>;
    fn reset_to_vanilla(&mut self) -> anyhow::Result<()>;
    fn load_config(&mut self, value: &toml::value::Table) -> anyhow::Result<()>;
    fn save_config(&self, into: &mut toml::value::Table) -> anyhow::Result<()>;
    /// Where the setting goes in the Edit Tweaks tab (`None` for the rest).
    fn section(&self) -> Option<EditSection>;
}

pub struct Setting<T: Copy> {
    value: T,
    defaults: Defaults<T>,
    config_key: Option<String>,
    section: Option<EditSection>,
    inner: Box<dyn SettingImpl<T> + Send + Sync>,
}

impl<T: Copy> Setting<T> {
    fn new(
        inner: impl SettingImpl<T> + Send + Sync + 'static,
        defaults: Defaults<T>,
        config_key: Option<String>,
        section: Option<EditSection>,
    ) -> Self {
        Self {
            value: defaults.default,
            defaults,
            config_key,
            section,
            inner: Box::new(inner) as _,
        }
    }

    fn set(&mut self, value: T) -> anyhow::Result<()> {
        self.value = value;
        self.inner.set(value)
    }
}

impl<T: Copy + PartialEq + Serialize + for<'a> Deserialize<'a>> SettingUntyped for Setting<T> {
    fn render(&mut self, ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
        self.inner.render(&mut self.value, &self.defaults, ui)
    }

    fn reset_to_default(&mut self) -> anyhow::Result<()> {
        self.set(self.defaults.default)
    }

    fn reset_to_vanilla(&mut self) -> anyhow::Result<()> {
        self.set(self.defaults.vanilla)
    }

    fn load_config(&mut self, value: &toml::value::Table) -> anyhow::Result<()> {
        if let Some(key) = &self.config_key {
            if let Some(value) = value.get(key) {
                self.set(toml::Value::try_into(value.clone())?)?;
            }
        }

        Ok(())
    }

    fn save_config(&self, into: &mut toml::value::Table) -> anyhow::Result<()> {
        if let Some(key) = &self.config_key {
            into.insert(key.clone(), toml::Value::try_from(self.value)?);
        }

        Ok(())
    }

    fn section(&self) -> Option<EditSection> {
        self.section
    }
}

pub trait SettingImpl<T> {
    fn set(&mut self, value: T) -> anyhow::Result<()>;
    fn render(
        &mut self,
        _value: &mut T,
        _defaults: &Defaults<T>,
        _ui: &hudhook::imgui::Ui,
    ) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A setting's label in the active language. The English label stays the widget's ID, so
/// switching language doesn't change which widget is which.
pub(crate) fn translated_label(label: &str) -> String {
    format!("{}###{label}", crate::i18n::tr(label))
}

/// A setting's tooltip in the active language, followed by its default and vanilla values.
pub(crate) fn translated_tooltip<T: std::fmt::Display>(tooltip: &str, defaults: &Defaults<T>) -> String {
    use crate::i18n::tr;
    // builders store the tooltip with a line break added; the text to translate is without it
    let trimmed = tooltip.trim_end_matches('\n');
    let mut text = tr(trimmed);
    if std::ptr::eq(text, trimmed) {
        // the text in the source may have ended with a line break of its own
        text = tr(tooltip).trim_end_matches('\n');
    }
    let values = tr("(default: {}, vanilla: {})")
        .replacen("{}", &defaults.default.to_string(), 1)
        .replacen("{}", &defaults.vanilla.to_string(), 1);
    if text.is_empty() { values } else { format!("{text}\n{values}") }
}

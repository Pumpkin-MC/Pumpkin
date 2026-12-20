use crate::pumpkin::plugin::forms::{CustomForm, ModalForm, SimpleForm};
use crate::state::PluginHostState;
use pumpkin_util::translation::Locale;
use serde_json::Value;

pub trait FormsHostStateExt {
    fn serialize_simple_form(&mut self, form: SimpleForm, locale: Locale) -> Value;
    fn serialize_modal_form(&mut self, form: ModalForm, locale: Locale) -> Value;
    fn serialize_custom_form(&mut self, form: CustomForm, locale: Locale) -> Value;
}

impl FormsHostStateExt for PluginHostState {
    fn serialize_simple_form(&mut self, form: SimpleForm, locale: Locale) -> Value {
        form.into_host(self)
            .expect("Couldn't get text component")
            .to_json(locale)
    }

    fn serialize_modal_form(&mut self, form: ModalForm, locale: Locale) -> Value {
        form.into_host(self)
            .expect("Couldn't get text component")
            .to_json(locale)
    }

    fn serialize_custom_form(&mut self, form: CustomForm, locale: Locale) -> Value {
        form.into_host(self)
            .expect("Couldn't get text component")
            .to_json(locale)
    }
}

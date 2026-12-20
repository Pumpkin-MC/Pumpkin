use pumpkin_macros::api;
use pumpkin_util::translation::Locale;
use serde_json::{Value, json};

pub const API_SINCE: &str = "0.1.0";

#[api(resource = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;

#[api]
pub enum ImageType {
    Url,
    Path,
}

#[api]
pub struct FormImage {
    pub r#type: ImageType,
    pub data: String,
}

#[api]
pub struct SimpleFormButton {
    pub text: TextComponent,
    pub image: Option<FormImage>,
}

#[api]
pub struct SimpleForm {
    pub title: TextComponent,
    pub content: TextComponent,
    pub buttons: Vec<SimpleFormButton>,
}

#[api]
pub struct ModalForm {
    pub title: TextComponent,
    pub content: TextComponent,
    pub button1: TextComponent,
    pub button2: TextComponent,
}

#[api]
pub enum CustomFormElement {
    Label(TextComponent),
    Toggle((TextComponent, bool)),
    /// `(text, min, max, step, default)`
    Slider((TextComponent, f32, f32, f32, f32)),
    /// `(text, steps, default)`
    StepSlider((TextComponent, Vec<String>, u32)),
    /// `(text, options, default)`
    Dropdown((TextComponent, Vec<String>, u32)),
    /// `(text, placeholder, default)`
    Input((TextComponent, String, String)),
}

#[api]
pub struct CustomForm {
    pub title: TextComponent,
    pub elements: Vec<CustomFormElement>,
}

#[api]
pub enum Form {
    Simple(SimpleForm),
    Modal(ModalForm),
    Custom(CustomForm),
}

impl SimpleForm {
    #[must_use]
    pub fn to_json(self, locale: Locale) -> Value {
        let buttons: Vec<Value> = self
            .buttons
            .into_iter()
            .map(|button| {
                let mut obj = json!({ "text": button.text.0.get_text(locale) });
                if let Some(image) = button.image
                    && let Some(obj) = obj.as_object_mut()
                {
                    obj.insert(
                        "image".to_string(),
                        json!({
                            "type": match image.r#type {
                                ImageType::Url => "url",
                                ImageType::Path => "path",
                            },
                            "data": image.data
                        }),
                    );
                }
                obj
            })
            .collect();

        json!({
            "type": "form",
            "title": self.title.0.get_text(locale),
            "content": self.content.0.get_text(locale),
            "buttons": buttons
        })
    }
}

impl ModalForm {
    #[must_use]
    pub fn to_json(self, locale: Locale) -> Value {
        json!({
            "type": "modal",
            "title": self.title.0.get_text(locale),
            "content": self.content.0.get_text(locale),
            "button1": self.button1.0.get_text(locale),
            "button2": self.button2.0.get_text(locale)
        })
    }
}

impl CustomForm {
    #[must_use]
    pub fn to_json(self, locale: Locale) -> Value {
        let elements: Vec<Value> = self
            .elements
            .into_iter()
            .map(|element| match element {
                CustomFormElement::Label(text) => json!({
                    "type": "label",
                    "text": text.0.get_text(locale)
                }),
                CustomFormElement::Toggle((text, default)) => json!({
                    "type": "toggle",
                    "text": text.0.get_text(locale),
                    "default": default
                }),
                CustomFormElement::Slider((text, min, max, step, default)) => json!({
                    "type": "slider",
                    "text": text.0.get_text(locale),
                    "min": min,
                    "max": max,
                    "step": step,
                    "default": default
                }),
                CustomFormElement::StepSlider((text, steps, default)) => json!({
                    "type": "step_slider",
                    "text": text.0.get_text(locale),
                    "steps": steps,
                    "default": default
                }),
                CustomFormElement::Dropdown((text, options, default)) => json!({
                    "type": "dropdown",
                    "text": text.0.get_text(locale),
                    "options": options,
                    "default": default
                }),
                CustomFormElement::Input((text, placeholder, default)) => json!({
                    "type": "input",
                    "text": text.0.get_text(locale),
                    "placeholder": placeholder,
                    "default": default
                }),
            })
            .collect();

        json!({
            "type": "custom_form",
            "title": self.title.0.get_text(locale),
            "content": elements
        })
    }
}

impl Form {
    #[must_use]
    pub fn to_json(self, locale: Locale) -> Value {
        match self {
            Self::Simple(form) => form.to_json(locale),
            Self::Modal(form) => form.to_json(locale),
            Self::Custom(form) => form.to_json(locale),
        }
    }
}

//! Enums that are nothing but a list of names.

use crate::assets::read_json;
use crate::names;

use proc_macro2::TokenStream;
use quote::quote;

pub fn build_entity_pose() -> TokenStream {
    let variants = names::variants(&read_json::<Vec<String>>("entity_pose.json"));
    quote! {
        #[derive(Debug, PartialEq, Clone, Copy)]
        pub enum EntityPose {
            #variants
        }
    }
}

pub fn build_scoreboard_slot() -> TokenStream {
    let variants = names::variants(&read_json::<Vec<String>>("scoreboard_display_slot.json"));
    quote! {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum ScoreboardDisplaySlot {
            #variants
        }
    }
}

pub fn build_screen() -> TokenStream {
    let variants = names::variants(&read_json::<Vec<String>>("screens.json"));
    quote! {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum WindowType {
            #variants
        }
    }
}

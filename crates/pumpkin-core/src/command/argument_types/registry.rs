use crate::command::CommandSource;
use crate::command::argument_types::argument_type::{ArgumentType, JavaClientArgumentType};
use crate::command::argument_types::resource::ENCHANTMENT_ARGUMENT;
use crate::command::argument_types::resource_or_tag::{
    ERROR_UNKNOWN_RESOURCE, ERROR_UNKNOWN_TAG, ResourceOrTag, ResourceOrTagKeyArgument,
};
use crate::command::context::command_context::CommandContext;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::string_reader::StringReader;
use crate::command::suggestion::suggestions::{Suggestions, SuggestionsBuilder};
use crate::data::datapack::DatapackManager;
use pumpkin_util::text::TextComponent;

/// Unlike a resource key, a resource must exist in its registry.
pub struct RegistryArgument {
    pub key: ResourceOrTagKeyArgument,
    pub allow_tags: bool,
}

impl RegistryArgument {
    fn read(
        &self,
        reader: &mut StringReader,
        packs: Option<&DatapackManager>,
    ) -> Result<ResourceOrTag, CommandSyntaxError> {
        let start = reader.cursor();
        let value = ArgumentType::<CommandSource>::parse(&self.key, reader)?;
        let registry = &self.key.0;
        let (error, id) = match &value {
            ResourceOrTag::Resource(id) => (&ERROR_UNKNOWN_RESOURCE, id),
            ResourceOrTag::Tag(id) => (&ERROR_UNKNOWN_TAG, id),
        };
        if self.allow_tags || matches!(value, ResourceOrTag::Resource(_)) {
            let known = value.static_status(registry);
            if known == Some(true) {
                return Ok(value);
            }
            let dynamic = packs.and_then(|packs| {
                let registry = registry.to_string();
                let id = id.to_string();
                match value {
                    ResourceOrTag::Resource(_) => {
                        packs.dynamic_registry_entry_status(&registry, &id)
                    }
                    ResourceOrTag::Tag(_) => packs.tag_status(&registry, &id),
                }
            });
            if dynamic.or(known) != Some(false) {
                return Ok(value);
            }
        }
        reader.set_cursor(start);
        Err(error.create(
            reader,
            TextComponent::text(id.to_string()),
            TextComponent::text(registry.to_string()),
        ))
    }
}

impl ArgumentType<CommandSource> for RegistryArgument {
    type Item = ResourceOrTag;

    fn parse(&self, reader: &mut StringReader) -> Result<ResourceOrTag, CommandSyntaxError> {
        self.read(reader, None)
    }

    fn parse_with_source(
        &self,
        reader: &mut StringReader,
        source: &CommandSource,
    ) -> Result<ResourceOrTag, CommandSyntaxError> {
        self.read(
            reader,
            source
                .server
                .as_ref()
                .map(|server| server.datapack_manager.as_ref()),
        )
    }

    fn list_suggestions(
        &self,
        context: &CommandContext,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        if self.allow_tags {
            self.key.list_suggestions(context, builder)
        } else if self.key.0 == *ENCHANTMENT_ARGUMENT.0 {
            ENCHANTMENT_ARGUMENT.list_suggestions(context, builder)
        } else {
            builder.build()
        }
    }

    fn client_side_parser(&self) -> JavaClientArgumentType {
        let identifier = self.key.0.clone();
        if self.allow_tags {
            JavaClientArgumentType::ResourceOrTag { identifier }
        } else {
            JavaClientArgumentType::Resource { identifier }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::recipe::RecipeManager;
    use pumpkin_util::identifier::Identifier;
    use std::fs;

    #[test]
    fn partial_registry_and_loaded_tags_are_validated_separately() {
        let world = tempfile::tempdir().unwrap();
        let pack = world.path().join("datapacks/example");
        let tags = pack.join("data/example/tags/worldgen/placed_feature");
        fs::create_dir_all(&tags).unwrap();
        fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":""}}"#).unwrap();
        fs::write(tags.join("present.json"), r#"{"values":[]}"#).unwrap();

        let configured = pack.join("data/example/tags/worldgen/configured_feature");
        fs::create_dir_all(&configured).unwrap();
        fs::write(configured.join("present.json"), r#"{"values":[]}"#).unwrap();

        let spells = pack.join("data/example/spells");
        fs::create_dir_all(&spells).unwrap();
        fs::write(spells.join("fire.json"), "{}").unwrap();

        let packs = DatapackManager::new();
        packs.load_all(
            world.path(),
            &["file/example".into()],
            &RecipeManager::new(),
        );
        let accepts = |registry: &str, input: &str| {
            let arg = RegistryArgument {
                key: ResourceOrTagKeyArgument(Identifier::parse(registry).unwrap()),
                allow_tags: true,
            };
            arg.read(&mut StringReader::new(input), Some(&packs))
                .is_ok()
        };
        let features = "minecraft:worldgen/placed_feature";
        assert!(accepts(features, "minecraft:ore_coal_upper"));
        assert!(!accepts(features, "example:missing"));
        assert!(accepts(features, "#example:present"));
        assert!(!accepts(features, "#example:missing"));
        let configured = "minecraft:worldgen/configured_feature";
        assert!(accepts(configured, "#example:present"));
        assert!(!accepts(configured, "#example:missing"));
        assert!(accepts("example:spells", "example:fire"));
        assert!(!accepts("example:spells", "minecraft:missing"));
    }
}

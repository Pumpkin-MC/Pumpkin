use pumpkin_data::effect::StatusEffect;
use pumpkin_data::structures::StructureKeys;
use pumpkin_data::tag::{self, RegistryKey};
use pumpkin_data::translation;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::text::TextComponent;

use crate::argument_types::FromStringReader;
use crate::argument_types::argument_type::{ArgumentType, JavaClientArgumentType};
use crate::context::command_context::CommandContext;
use crate::errors::command_syntax_error::CommandSyntaxError;
use crate::errors::error_types::CommandErrorType;
use crate::string_reader::StringReader;
use crate::suggestion::suggestions::{Suggestions, SuggestionsBuilder};

pub static BIOME_REGISTRY: Identifier = Identifier::vanilla_static("worldgen/biome");
pub static STRUCTURE_REGISTRY: Identifier = Identifier::vanilla_static("worldgen/structure");
pub static POI_REGISTRY: Identifier = Identifier::vanilla_static("point_of_interest_type");
pub static MOB_EFFECT_REGISTRY: Identifier = Identifier::vanilla_static("mob_effect");

pub static ERROR_UNKNOWN_RESOURCE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::ARGUMENT_RESOURCE_NOT_FOUND,
    translation::java::ARGUMENT_RESOURCE_NOT_FOUND,
);

pub static ERROR_UNKNOWN_TAG: CommandErrorType<2> = CommandErrorType::new(
    translation::java::ARGUMENT_RESOURCE_TAG_NOT_FOUND,
    translation::java::ARGUMENT_RESOURCE_TAG_NOT_FOUND,
);

/// A parsed reference to either a single registry entry or a `#`-prefixed tag
/// of entries, as produced by [`ResourceOrTagKeyArgument`] and
/// [`ResourceOrTagArgument`].
#[derive(Debug, Clone)]
pub enum ResourceOrTag {
    Resource(Identifier),
    Tag(Identifier),
}

impl ResourceOrTag {
    /// The user-facing form of this reference (vanilla's `asPrintable`):
    /// `namespace:path` for entries, `#namespace:path` for tags.
    #[must_use]
    pub fn printable(&self) -> String {
        match self {
            Self::Resource(id) => id.to_string(),
            Self::Tag(id) => format!("#{id}"),
        }
    }

    /// The ids of the biomes this names: the entry itself or the tag's members.
    #[must_use]
    pub fn biome_ids(&self) -> Vec<u8> {
        use pumpkin_data::biome::Biome;
        match self {
            Self::Resource(id) => Biome::from_name(id.path())
                .map(|b| b.id)
                .into_iter()
                .collect(),
            Self::Tag(id) => tag::get_tag_values(RegistryKey::WorldgenBiome, &id.to_string())
                .into_iter()
                .flatten()
                .filter_map(|name| Biome::from_name(name))
                .map(|b| b.id)
                .collect(),
        }
    }

    /// The status effect this names.
    #[must_use]
    pub fn mob_effect(&self) -> Option<&'static StatusEffect> {
        match self {
            Self::Resource(id) => find_mob_effect(id),
            Self::Tag(_) => None,
        }
    }

    fn from_string_reader(reader: &mut StringReader) -> Result<Self, CommandSyntaxError> {
        if reader.peek() == Some('#') {
            reader.skip();
            Ok(Self::Tag(Identifier::from_reader(reader)?))
        } else {
            Ok(Self::Resource(Identifier::from_reader(reader)?))
        }
    }
}

fn find_mob_effect(id: &Identifier) -> Option<&'static StatusEffect> {
    if id.is_vanilla() {
        StatusEffect::from_name(id.path())
    } else {
        None
    }
}

/// Registry-aware suggestions shared by both argument types: the known entry
/// ids plus, when tag data exists for the registry, its `#`-prefixed tags.
fn suggest_for_registry(registry: &Identifier, builder: SuggestionsBuilder) -> Suggestions {
    let tags = |key: RegistryKey| tag::get_latest_map(key).keys().copied();

    if *registry == STRUCTURE_REGISTRY {
        let structures = StructureKeys::all_names()
            .iter()
            .map(|&name| name.to_string());
        builder
            .filter_and_suggest_tags(tags(RegistryKey::WorldgenStructure))
            .filter_and_suggest_iter(structures)
            .build()
    } else if *registry == BIOME_REGISTRY {
        let biomes = pumpkin_data::biome::Biome::ALL
            .iter()
            .map(|biome| format!("minecraft:{}", biome.registry_id));
        builder
            .filter_and_suggest_tags(tags(RegistryKey::WorldgenBiome))
            .filter_and_suggest_iter(biomes)
            .build()
    } else if *registry == MOB_EFFECT_REGISTRY {
        let effects = StatusEffect::ALL
            .iter()
            .map(|effect| effect.minecraft_name.to_string());
        builder.filter_and_suggest_iter(effects).build()
    } else if *registry == POI_REGISTRY {
        // There is no generated POI type registry (yet), so offer the types
        // known from tag data plus the ones the server actually creates.
        let poi_types = [
            "minecraft:armorer",
            "minecraft:butcher",
            "minecraft:cartographer",
            "minecraft:cleric",
            "minecraft:farmer",
            "minecraft:fisherman",
            "minecraft:fletcher",
            "minecraft:leatherworker",
            "minecraft:librarian",
            "minecraft:mason",
            "minecraft:shepherd",
            "minecraft:toolsmith",
            "minecraft:weaponsmith",
            "minecraft:home",
            "minecraft:meeting",
            "minecraft:beehive",
            "minecraft:bee_nest",
            "minecraft:nether_portal",
            "minecraft:lodestone",
            "minecraft:lightning_rod",
        ];
        builder
            .filter_and_suggest_tags(tags(RegistryKey::PointOfInterestType))
            .filter_and_suggest_iter(poi_types.iter().map(|&s| s.to_string()))
            .build()
    } else {
        builder.build()
    }
}

/// An argument type that parses an entry id or `#`-tag of a registry.
///
/// The value is not validated against the registry, like vanilla's
/// `ResourceOrTagKeyArgument`; resolution (and the matching error) is left to
/// the command.
pub struct ResourceOrTagKeyArgument(pub Identifier);

impl<S: crate::source::CommandSource> ArgumentType<S> for ResourceOrTagKeyArgument {
    type Item = ResourceOrTag;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        ResourceOrTag::from_string_reader(reader)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<S>,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        suggest_for_registry(&self.0, builder)
    }

    fn client_side_parser(&self) -> JavaClientArgumentType {
        JavaClientArgumentType::ResourceOrTagKey {
            identifier: self.0.clone(),
        }
    }

    fn examples(&self) -> Vec<String> {
        examples!("foo", "foo:bar", "#foo")
    }
}

/// An argument type that parses and validates an entry id or `#`-tag of a
/// registry.
///
/// Validation happens at parse time where registry data is available, like
/// vanilla's `ResourceOrTagArgument`: it currently covers biome ids and the
/// tags of every registry with generated tag data; ids of registries without
/// generated entry data (such as POI types) are accepted as-is.
pub struct ResourceOrTagArgument(pub Identifier);

impl<S: crate::source::CommandSource> ArgumentType<S> for ResourceOrTagArgument {
    type Item = ResourceOrTag;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        let value = ResourceOrTag::from_string_reader(reader)?;

        match &value {
            ResourceOrTag::Resource(id) => {
                let known = if self.0 == BIOME_REGISTRY {
                    id.is_vanilla() && pumpkin_data::biome::Biome::from_name(id.path()).is_some()
                } else if self.0 == MOB_EFFECT_REGISTRY {
                    find_mob_effect(id).is_some()
                } else {
                    true
                };
                if !known {
                    return Err(ERROR_UNKNOWN_RESOURCE.create_without_context(
                        TextComponent::text(id.to_string()),
                        TextComponent::text(self.0.to_string()),
                    ));
                }
            }
            ResourceOrTag::Tag(id) => {
                if self.0 == MOB_EFFECT_REGISTRY {
                    return Err(ERROR_UNKNOWN_TAG.create_without_context(
                        TextComponent::text(id.to_string()),
                        TextComponent::text(self.0.to_string()),
                    ));
                }

                let registry_key = if self.0 == BIOME_REGISTRY {
                    Some(RegistryKey::WorldgenBiome)
                } else if self.0 == POI_REGISTRY {
                    Some(RegistryKey::PointOfInterestType)
                } else {
                    None
                };

                if let Some(key) = registry_key
                    && tag::get_tag_values(key, &id.to_string()).is_none()
                {
                    return Err(ERROR_UNKNOWN_TAG.create_without_context(
                        TextComponent::text(id.to_string()),
                        TextComponent::text(self.0.to_string()),
                    ));
                }
            }
        }

        Ok(value)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<S>,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        suggest_for_registry(&self.0, builder)
    }

    fn client_side_parser(&'_ self) -> JavaClientArgumentType {
        JavaClientArgumentType::ResourceOrTag {
            identifier: self.0.clone(),
        }
    }

    fn examples(&self) -> Vec<String> {
        examples!("foo", "foo:bar", "#foo")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggestion::Suggestion;

    fn suggest(input: &str) -> Vec<String> {
        suggest_for_registry(&BIOME_REGISTRY, SuggestionsBuilder::new(input, 0))
            .suggestions
            .iter()
            .map(Suggestion::text_as_string)
            .collect()
    }

    /// Vanilla only offers tags once the input starts with `#`, and matches
    /// the rest against the tag id without it.
    #[test]
    fn tags_need_hash_and_match_after_it() {
        let tagged = suggest("#is_oc");
        assert!(tagged.contains(&"#minecraft:is_ocean".to_string()));
        assert!(tagged.iter().all(|text| text.starts_with('#')));

        let plain = suggest("ocean");
        assert!(plain.contains(&"minecraft:ocean".to_string()));
        assert!(plain.iter().all(|text| !text.starts_with('#')));
    }
}

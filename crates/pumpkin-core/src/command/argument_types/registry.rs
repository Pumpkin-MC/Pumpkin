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
use crate::server::Server;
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
        server: Option<&Server>,
    ) -> Result<ResourceOrTag, CommandSyntaxError> {
        let start = reader.cursor();
        let value = ArgumentType::<CommandSource>::parse(&self.key, reader)?;
        let registry = &self.key.0;
        let (error, id) = match &value {
            ResourceOrTag::Resource(id) => {
                let known = value.static_status(registry);
                if known == Some(true) {
                    return Ok(value);
                }
                let dynamic = server.and_then(|server| {
                    server
                        .datapack_manager
                        .dynamic_registry_entry_status(&registry.to_string(), &id.to_string())
                });
                if dynamic.or(known) != Some(false) {
                    return Ok(value);
                }
                (&ERROR_UNKNOWN_RESOURCE, id)
            }
            ResourceOrTag::Tag(id) => {
                if self.allow_tags
                    && (value.static_status(registry) != Some(false)
                        || server.is_some_and(|server| {
                            server
                                .datapack_manager
                                .has_tag(&registry.to_string(), &id.to_string())
                        }))
                {
                    return Ok(value);
                }
                (&ERROR_UNKNOWN_TAG, id)
            }
        };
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
        self.read(reader, source.server.as_deref())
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

//! ItemPredicate and the partial component tests used by LockCode.
use super::{
    AttributeModifiersImpl, BundleContentsImpl, ContainerImpl, CustomDataImpl, DamageImpl,
    EnchantmentsImpl, FireworkExplosionImpl, FireworksImpl, IDSet, JukeboxPlayableImpl, Modifier,
    PotionContentsImpl, StoredEnchantmentsImpl, TrimImpl, VillagerVariantImpl,
    WritableBookContentImpl, WrittenBookContentImpl, slot_to_name,
};
use crate::{
    data_component::DataComponent,
    enchantment::Enchantment,
    item::Item,
    item_stack::ItemStack,
    potion::Potion,
    tag::{self, RegistryKey, Taggable},
};
use pumpkin_nbt::{
    compound::NbtCompound,
    tag::{NbtTag, compare_compound},
};

pub(super) fn matches(test: &NbtCompound, stack: &ItemStack) -> bool {
    if let Some(items) = test.get("items")
        && (stack.is_empty()
            || !IDSet::<Item>::read(items).is_some_and(|set| set.contains(stack.item)))
    {
        return false;
    }
    let count = if stack.is_empty() {
        0
    } else {
        i32::from(stack.item_count)
    };
    if !in_range(test.get("count"), count) {
        return false;
    }
    if let Some(exact) = test.get("components") {
        let Some(exact) = exact.extract_compound() else {
            return false;
        };
        for (name, value) in &exact.child_tags {
            let Some(id) = DataComponent::try_from_name(name) else {
                return false;
            };
            let Some(expected) = super::read_data(id, value) else {
                return false;
            };
            if stack.is_empty()
                || !stack
                    .get_data_component_by_id(id)
                    .is_some_and(|actual| actual.equal(expected.as_ref()))
            {
                return false;
            }
        }
    }
    test.get("predicates").is_none_or(|predicates| {
        predicates.extract_compound().is_some_and(|tests| {
            tests
                .child_tags
                .iter()
                .all(|(name, value)| partial(path(name), value, stack))
        })
    })
}

fn path(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

fn in_range(bounds: Option<&NbtTag>, actual: impl Into<f64>) -> bool {
    let actual = actual.into();
    match bounds {
        None => true,
        Some(NbtTag::Compound(bounds)) => {
            bounds
                .get("min")
                .is_none_or(|min| min.as_numeric_double().is_some_and(|v| v <= actual))
                && bounds
                    .get("max")
                    .is_none_or(|max| max.as_numeric_double().is_some_and(|v| v >= actual))
        }
        Some(exact) => exact.as_numeric_double() == Some(actual),
    }
}

fn holder_set(test: &NbtTag, id: &str) -> bool {
    let matches = |tag: &NbtTag| {
        tag.extract_string()
            .is_some_and(|name| path(name) == path(id))
    };
    match test {
        NbtTag::List(names) => names.iter().any(matches),
        _ => matches(test),
    }
}

fn flag(test: &NbtCompound, key: &str, value: bool) -> bool {
    test.get(key)
        .is_none_or(|tag| tag.extract_bool() == Some(value))
}

fn text(test: &NbtCompound, key: &str, value: &str) -> bool {
    test.get(key)
        .is_none_or(|tag| tag.extract_string() == Some(value))
}

fn collection<T>(
    test: Option<&NbtTag>,
    values: impl Iterator<Item = T> + Clone,
    matches: impl Fn(&NbtTag, T) -> bool,
) -> bool {
    let Some(test) = test else { return true };
    let Some(test) = test.extract_compound() else {
        return false;
    };
    if let Some(size) = test.get("size")
        && !in_range(Some(size), values.clone().count() as i32)
    {
        return false;
    }
    if let Some(contains) = test.get("contains")
        && !contains.extract_list().is_some_and(|tests| {
            tests
                .iter()
                .all(|entry| values.clone().any(|value| matches(entry, value)))
        })
    {
        return false;
    }
    test.get("count").is_none_or(|counts| {
        counts.extract_list().is_some_and(|counts| {
            counts.iter().all(|entry| {
                let Some(entry) = entry.extract_compound() else {
                    return false;
                };
                let (Some(test), Some(count)) = (entry.get("test"), entry.get("count")) else {
                    return false;
                };
                let actual = values
                    .clone()
                    .map(|value| i32::from(matches(test, value)))
                    .sum::<i32>();
                in_range(Some(count), actual)
            })
        })
    })
}

fn enchantments(test: &NbtTag, applied: &[(&Enchantment, i32)]) -> bool {
    test.extract_list().is_some_and(|tests| {
        tests.iter().all(|entry| {
            let Some(entry) = entry.extract_compound() else {
                return false;
            };
            applied.iter().any(|(enchantment, level)| {
                let selected = entry.get("enchantments").is_none_or(|ids| {
                    if let Some(tag) = ids.extract_string().and_then(|s| s.strip_prefix('#')) {
                        enchantment.is_tagged_with(tag) == Some(true)
                    } else {
                        holder_set(ids, enchantment.registry_key)
                    }
                });
                selected && *level != 0 && in_range(entry.get("levels"), *level)
            })
        })
    })
}

fn explosion(test: &NbtTag, value: &FireworkExplosionImpl) -> bool {
    test.extract_compound().is_some_and(|test| {
        text(test, "shape", value.shape.to_name())
            && flag(test, "has_twinkle", value.has_twinkle)
            && flag(test, "has_trail", value.has_trail)
    })
}

fn modifier(test: &NbtTag, value: &Modifier) -> bool {
    test.extract_compound().is_some_and(|test| {
        test.get("attribute")
            .is_none_or(|ids| holder_set(ids, value.r#type.name))
            && test.get("id").is_none_or(|id| {
                id.extract_string()
                    .is_some_and(|id| path(id) == path(&value.id))
            })
            && in_range(test.get("amount"), value.amount)
            && text(test, "operation", value.operation.to_name())
            && text(test, "slot", slot_to_name(&value.slot))
    })
}

fn potion_contents(test: &NbtCompound, contents: &PotionContentsImpl) -> bool {
    let potion = contents
        .potion_id
        .and_then(|id| u8::try_from(id).ok())
        .and_then(Potion::from_id);
    if let Some(ids) = test.get("potions") {
        let Some(potion) = potion else { return false };
        let selected = if let Some(name) = ids.extract_string().and_then(|s| s.strip_prefix('#')) {
            tag::get_tag_ids(RegistryKey::Potion, name)
                .or_else(|| {
                    tag::get_tag_ids(RegistryKey::Potion, &format!("minecraft:{}", path(name)))
                })
                .is_some_and(|ids| ids.contains(&u16::from(potion.id)))
        } else {
            holder_set(ids, potion.name)
        };
        if !selected {
            return false;
        }
    }
    let base = potion.into_iter().flat_map(|p| p.effects).map(|e| {
        (
            e.effect_type.minecraft_name,
            i32::from(e.amplifier),
            e.duration,
            e.ambient,
            e.show_particles,
        )
    });
    let custom = contents.custom_effects.iter().map(|e| {
        (
            e.effect_id.as_ref(),
            e.amplifier,
            e.duration,
            e.ambient,
            e.show_particles,
        )
    });
    collection(
        test.get("effects"),
        base.chain(custom),
        |entry, (id, amp, duration, ambient, visible)| {
            let Some(effects) = entry.extract_compound() else {
                return false;
            };
            effects.child_tags.iter().any(|(name, bounds)| {
                path(name) == path(id)
                    && bounds.extract_compound().is_some_and(|bounds| {
                        in_range(bounds.get("amplifier"), amp)
                            && in_range(bounds.get("duration"), duration)
                            && flag(bounds, "ambient", ambient)
                            && flag(bounds, "visible", visible)
                    })
            })
        },
    )
}

fn nested_item(test: &NbtTag, item: &ItemStack) -> bool {
    test.extract_compound()
        .is_some_and(|test| matches(test, item))
}

fn partial(name: &str, test: &NbtTag, stack: &ItemStack) -> bool {
    // These codecs use a list or a holder set instead of a field map.
    match name {
        "enchantments" => {
            return stack
                .get_data_component::<EnchantmentsImpl>()
                .is_some_and(|value| enchantments(test, &value.enchantment));
        }
        "stored_enchantments" => {
            return stack
                .get_data_component::<StoredEnchantmentsImpl>()
                .is_some_and(|value| enchantments(test, &value.enchantment));
        }
        "villager/variant" => {
            return stack
                .get_data_component::<VillagerVariantImpl>()
                .is_some_and(|value| holder_set(test, &value.value));
        }
        "firework_explosion" => {
            return stack
                .get_data_component::<FireworkExplosionImpl>()
                .is_some_and(|value| explosion(test, value));
        }
        _ => {}
    }
    let Some(test) = test.extract_compound() else {
        return false;
    };
    match name {
        "damage" => stack
            .get_data_component::<DamageImpl>()
            .is_some_and(|value| {
                in_range(test.get("damage"), value.damage)
                    && in_range(
                        test.get("durability"),
                        stack
                            .get_max_damage()
                            .unwrap_or_default()
                            .saturating_sub(value.damage),
                    )
            }),
        "custom_data" => stack.get_data_component::<CustomDataImpl>().map_or_else(
            || test.is_empty(),
            |value| compare_compound(test, &value.data),
        ),
        "potion_contents" => stack
            .get_data_component::<PotionContentsImpl>()
            .is_some_and(|value| potion_contents(test, value)),
        "container" => stack
            .get_data_component::<ContainerImpl>()
            .is_some_and(|value| {
                collection(
                    test.get("items"),
                    value
                        .items
                        .iter()
                        .map(|(_, item)| item)
                        .filter(|item| !item.is_empty()),
                    nested_item,
                )
            }),
        "bundle_contents" => stack
            .get_data_component::<BundleContentsImpl>()
            .is_some_and(|value| collection(test.get("items"), value.items.iter(), nested_item)),
        "fireworks" => stack
            .get_data_component::<FireworksImpl>()
            .is_some_and(|value| {
                in_range(test.get("flight_duration"), value.flight_duration)
                    && collection(test.get("explosions"), value.explosions.iter(), explosion)
            }),
        "writable_book_content" => stack
            .get_data_component::<WritableBookContentImpl>()
            .is_some_and(|value| {
                collection(test.get("pages"), value.pages.iter(), |page, actual| {
                    page.extract_string() == Some(actual.as_str())
                })
            }),
        "written_book_content" => stack
            .get_data_component::<WrittenBookContentImpl>()
            .is_some_and(|value| {
                text(test, "author", &value.author)
                    && text(test, "title", &value.title)
                    && in_range(test.get("generation"), value.generation)
                    && flag(test, "resolved", value.resolved)
                    && collection(test.get("pages"), value.pages.iter(), |page, actual| {
                        super::book::read_component(page).as_ref() == Some(actual)
                    })
            }),
        "attribute_modifiers" => stack
            .get_data_component::<AttributeModifiersImpl>()
            .is_some_and(|value| {
                collection(
                    test.get("modifiers"),
                    value.attribute_modifiers.iter(),
                    modifier,
                )
            }),
        "trim" => stack.get_data_component::<TrimImpl>().is_some_and(|value| {
            test.get("material").is_none_or(|ids| {
                value
                    .material
                    .extract_string()
                    .is_some_and(|id| holder_set(ids, id))
            }) && test.get("pattern").is_none_or(|ids| {
                value
                    .pattern
                    .extract_string()
                    .is_some_and(|id| holder_set(ids, id))
            })
        }),
        "jukebox_playable" => stack
            .get_data_component::<JukeboxPlayableImpl>()
            .is_some_and(|value| {
                test.get("song")
                    .is_none_or(|ids| holder_set(ids, value.song))
            }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_component_impl::LockImpl;
    use pumpkin_nbt::nbt_compound_tag;

    #[test]
    fn container_lock_counts_nested_keys_by_partial_custom_data() {
        let key = nbt_compound_tag! {
            "items": NbtTag::String("tripwire_hook".into()),
            "predicates": nbt_compound_tag! {
                "minecraft:custom_data": nbt_compound_tag! {
                    "keys": NbtTag::List(vec![NbtTag::String("vault".into())])
                }
            }
        };
        let lock = LockImpl::read_data(&nbt_compound_tag! {
            "predicates": nbt_compound_tag! {
                "minecraft:container": nbt_compound_tag! {
                    "items": nbt_compound_tag! {
                        "size": NbtTag::Int(2),
                        "count": NbtTag::List(vec![nbt_compound_tag! {
                            "test": key, "count": NbtTag::Int(1)
                        }])
                    }
                }
            }
        })
        .unwrap();
        let mut box_stack = ItemStack::new(1, &Item::SHULKER_BOX);
        let mut hook = ItemStack::new(1, &Item::TRIPWIRE_HOOK);
        let mut data = NbtCompound::new();
        data.put_list(
            "keys",
            vec![
                NbtTag::String("garden".into()),
                NbtTag::String("vault".into()),
            ],
        );
        data.put_int("serial", 42);
        hook.set_data_component(CustomDataImpl::new(data));
        let spare = ItemStack::new(1, &Item::TRIPWIRE_HOOK);
        for (items, expected) in [
            (vec![(0, spare.clone()), (1, spare.clone())], false),
            (vec![(0, spare), (1, hook.clone())], true),
            (vec![(0, hook.clone()), (1, hook)], false),
        ] {
            box_stack.set_data_component(ContainerImpl { items });
            assert_eq!(lock.unlocks_with(&box_stack), expected);
        }
    }
}

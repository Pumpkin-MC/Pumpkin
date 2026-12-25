use std::{borrow::Cow, collections::HashSet};

use super::{
    DynamicLootCondition, DynamicLootEntry, DynamicLootEntryKind, DynamicLootFunction,
    DynamicLootPool, DynamicLootTable, Item, ItemStack, LootCondition, LootContextParameters,
    LootEntry, LootEntryKind, LootFunction, LootFunctionKind, LootNumberProvider, LootPool,
    LootTable, LootTableHandle, RandomImpl, Taggable, Xoroshiro, add_stew_effect,
    apply_bonus_formula, check_condition, check_dynamic_condition, get_loot_table, smelt,
};
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::DataComponentImpl;
use pumpkin_data::effect::StatusEffect;
use pumpkin_util::identifier::Identifier;

#[derive(Clone, Copy)]
pub(super) enum Table<'a> {
    Static(&'a LootTable),
    Dynamic(&'a DynamicLootTable),
}

#[derive(Clone, Copy)]
enum Pool<'a> {
    Static(&'a LootPool),
    Dynamic(&'a DynamicLootPool),
}
#[derive(Clone, Copy)]
enum Entries<'a> {
    Static(&'a [LootEntry]),
    Dynamic(&'a [DynamicLootEntry]),
}
#[derive(Clone, Copy)]
enum Entry<'a> {
    Static(&'a LootEntry),
    Dynamic(&'a DynamicLootEntry),
}
#[derive(Clone, Copy)]
enum Functions<'a> {
    Static(&'a [LootFunction]),
    Dynamic(&'a [DynamicLootFunction]),
}
#[derive(Clone, Copy)]
enum Condition<'a> {
    Static(LootCondition),
    Dynamic(&'a DynamicLootCondition),
}

enum Kind<'a> {
    Item(&'a str),
    Dynamic(&'a str),
    Empty,
    Tag(&'a str, bool),
    Items(&'a [Cow<'static, str>], bool),
    Alternatives(Entries<'a>),
    Group(Entries<'a>),
    Sequence(Entries<'a>),
    Table(&'a str),
    InlineTable(Table<'a>),
}

impl Kind<'_> {
    fn items(&self) -> impl Iterator<Item = &str> {
        let (tag, items): (&[&str], &[Cow<'static, str>]) = match self {
            Self::Tag(name, _) => (Item::get_tag_values(name).unwrap_or_default(), &[]),
            Self::Items(items, _) => (&[], items),
            _ => (&[], &[]),
        };
        tag.iter().copied().chain(items.iter().map(Cow::as_ref))
    }
}

impl<'a> Table<'a> {
    fn pools(self) -> impl Iterator<Item = Pool<'a>> {
        let (s, d): (&[_], &[_]) = match self {
            Self::Static(table) => (table.pools, &[]),
            Self::Dynamic(table) => (&[], &table.pools),
        };
        s.iter()
            .map(Pool::Static)
            .chain(d.iter().map(Pool::Dynamic))
    }
    fn functions(self) -> Functions<'a> {
        match self {
            Self::Static(table) => Functions::Static(table.functions),
            Self::Dynamic(table) => Functions::Dynamic(&table.functions),
        }
    }
    const fn identity(self) -> *const () {
        match self {
            Self::Static(table) => std::ptr::from_ref(table).cast(),
            Self::Dynamic(table) => std::ptr::from_ref(table).cast(),
        }
    }
}
impl<'a> Pool<'a> {
    fn entries(self) -> Entries<'a> {
        match self {
            Self::Static(pool) => Entries::Static(pool.entries),
            Self::Dynamic(pool) => Entries::Dynamic(&pool.entries),
        }
    }
    const fn condition(self) -> Condition<'a> {
        match self {
            Self::Static(pool) => Condition::Static(pool.condition),
            Self::Dynamic(pool) => Condition::Dynamic(&pool.condition),
        }
    }
    fn functions(self) -> Functions<'a> {
        match self {
            Self::Static(pool) => Functions::Static(pool.functions),
            Self::Dynamic(pool) => Functions::Dynamic(&pool.functions),
        }
    }
    const fn rolls(self) -> (LootNumberProvider, LootNumberProvider) {
        match self {
            Self::Static(pool) => (pool.rolls, pool.bonus_rolls),
            Self::Dynamic(pool) => (pool.rolls, pool.bonus_rolls),
        }
    }
}
impl<'a> Entries<'a> {
    fn iter(self) -> impl Iterator<Item = Entry<'a>> {
        let (s, d): (&[_], &[_]) = match self {
            Self::Static(entries) => (entries, &[]),
            Self::Dynamic(entries) => (&[], entries),
        };
        s.iter()
            .map(Entry::Static)
            .chain(d.iter().map(Entry::Dynamic))
    }
}
impl<'a> Entry<'a> {
    fn kind(self) -> Kind<'a> {
        match self {
            Self::Static(entry) => match &entry.kind {
                LootEntryKind::Item(name) => Kind::Item(name),
                LootEntryKind::Dynamic(name) => Kind::Dynamic(name),
                LootEntryKind::Empty => Kind::Empty,
                LootEntryKind::Tag { name, expand } => Kind::Tag(name, *expand),
                LootEntryKind::Items { names, expand } => Kind::Items(names, *expand),
                LootEntryKind::Alternatives(entries) => {
                    Kind::Alternatives(Entries::Static(entries))
                }
                LootEntryKind::Group(children) => Kind::Group(Entries::Static(children)),
                LootEntryKind::Sequence(children) => Kind::Sequence(Entries::Static(children)),
                LootEntryKind::Table(key) => Kind::Table(key),
                LootEntryKind::InlineTable(table) => Kind::InlineTable(Table::Static(table)),
            },
            Self::Dynamic(entry) => match &entry.kind {
                DynamicLootEntryKind::Item(name) => Kind::Item(name),
                DynamicLootEntryKind::Dynamic(name) => Kind::Dynamic(name),
                DynamicLootEntryKind::Empty => Kind::Empty,
                DynamicLootEntryKind::Tag { name, expand } => Kind::Tag(name, *expand),
                DynamicLootEntryKind::Items { names, expand } => Kind::Items(names, *expand),
                DynamicLootEntryKind::Alternatives(entries) => {
                    Kind::Alternatives(Entries::Dynamic(entries))
                }
                DynamicLootEntryKind::Group(children) => Kind::Group(Entries::Dynamic(children)),
                DynamicLootEntryKind::Sequence(children) => {
                    Kind::Sequence(Entries::Dynamic(children))
                }
                DynamicLootEntryKind::Table(key) => Kind::Table(key),
                DynamicLootEntryKind::InlineTable(table) => {
                    Kind::InlineTable(Table::Dynamic(table))
                }
            },
        }
    }
    const fn condition(self) -> Condition<'a> {
        match self {
            Self::Static(entry) => Condition::Static(entry.condition),
            Self::Dynamic(entry) => Condition::Dynamic(&entry.condition),
        }
    }
    fn functions(self) -> Functions<'a> {
        match self {
            Self::Static(entry) => Functions::Static(entry.functions),
            Self::Dynamic(entry) => Functions::Dynamic(&entry.functions),
        }
    }
    fn weight(self, luck: f32) -> i32 {
        let (weight, quality) = match self {
            Self::Static(entry) => (entry.weight, entry.quality),
            Self::Dynamic(entry) => (entry.weight, entry.quality),
        };
        (weight as f32 + quality as f32 * luck).floor().max(0.0) as i32
    }
}
impl<'a> Functions<'a> {
    fn iter(self) -> impl Iterator<Item = (&'a LootFunctionKind, Condition<'a>, Option<&'a str>)> {
        let (s, d): (&[_], &[_]) = match self {
            Self::Static(functions) => (functions, &[]),
            Self::Dynamic(functions) => (&[], functions),
        };
        s.iter()
            .map(|function: &LootFunction| {
                (
                    &function.kind,
                    Condition::Static(function.condition),
                    function.enchantment,
                )
            })
            .chain(d.iter().map(|function: &DynamicLootFunction| {
                (
                    &function.kind,
                    Condition::Dynamic(&function.condition),
                    function.enchantment.as_deref(),
                )
            }))
    }
    const fn is_empty(self) -> bool {
        match self {
            Self::Static(functions) => functions.is_empty(),
            Self::Dynamic(functions) => functions.is_empty(),
        }
    }
}

struct Candidate<'a> {
    entry: Entry<'a>,
    item: Option<&'static Item>,
    parents: Vec<Functions<'a>>,
}
struct Stack {
    item: &'static Item,
    count: i32,
    patch: Vec<(DataComponent, Option<Box<dyn DataComponentImpl>>)>,
}

pub(super) fn generate(
    table: Table<'_>,
    seed: i64,
    params: &LootContextParameters<'_>,
) -> Vec<ItemStack> {
    generate_with_random(table, &mut Xoroshiro::from_seed(seed as u64), params)
}

pub(super) fn generate_with_random(
    table: Table<'_>,
    rng: &mut impl RandomImpl,
    params: &LootContextParameters<'_>,
) -> Vec<ItemStack> {
    let snapshot = params
        .world
        .and_then(|world| world.server.upgrade())
        .filter(|_| params.loot_tables.is_none())
        .map(|server| server.datapack_manager.advancement_definitions.load_full());
    let bound = snapshot.as_ref().map(|snapshot| LootContextParameters {
        loot_tables: Some(&snapshot.loot_tables),
        predicates: params.predicates.or(Some(&snapshot.predicates)),
        ..params.clone()
    });
    let params = bound.as_ref().unwrap_or(params);
    let has_silk_touch = params
        .tool
        .as_ref()
        .is_some_and(|tool| tool.get_enchantment_level(&pumpkin_data::Enchantment::SILK_TOUCH) > 0);
    let has_shears = params
        .tool
        .as_ref()
        .is_some_and(|tool| tool.item == &Item::SHEARS);
    let mut generator = Generator {
        params,
        rng,
        visited: HashSet::new(),
        has_silk_touch,
        has_shears,
    };
    let mut stacks = Vec::new();
    generator.table(table, &[], &mut stacks);
    let mut result = Vec::new();
    for stack in stacks {
        let max_count = i32::from(ItemStack::new(1, stack.item).get_max_stack_size());
        let mut count = stack.count;
        while count > 0 {
            let split = count.min(max_count);
            let mut item_stack = ItemStack::new(split as u8, stack.item);
            item_stack.patch = stack
                .patch
                .iter()
                .map(|(component, value)| {
                    (*component, value.as_ref().map(|value| value.clone_dyn()))
                })
                .collect();
            result.push(item_stack);
            count -= split;
        }
    }
    result
}

struct Generator<'a, 'b, R> {
    params: &'a LootContextParameters<'b>,
    rng: &'a mut R,
    visited: HashSet<*const ()>,
    has_silk_touch: bool,
    has_shears: bool,
}

fn chain<'a>(functions: Functions<'a>, outer: &[Functions<'a>]) -> Vec<Functions<'a>> {
    let mut chain = Vec::with_capacity(outer.len() + usize::from(!functions.is_empty()));
    if !functions.is_empty() {
        chain.push(functions);
    }
    chain.extend_from_slice(outer);
    chain
}

impl<R: RandomImpl> Generator<'_, '_, R> {
    fn test(&mut self, condition: Condition<'_>) -> bool {
        match condition {
            Condition::Static(condition) => check_condition(
                condition,
                self.has_silk_touch,
                self.has_shears,
                self.params,
                self.rng,
            ),
            Condition::Dynamic(condition) => check_dynamic_condition(
                condition,
                self.has_silk_touch,
                self.has_shears,
                self.params,
                self.rng,
            ),
        }
    }
    fn between(&mut self, min: i32, max: i32) -> i32 {
        if max <= min {
            return min;
        }
        min + self.rng.next_bounded_i32(max - min + 1)
    }
    fn number_int(&mut self, provider: LootNumberProvider) -> i32 {
        match provider {
            LootNumberProvider::Constant(value) => value as i32,
            LootNumberProvider::Uniform { min, max } => self.between(min as i32, max as i32),
            LootNumberProvider::Binomial { n, probability } => {
                (0..n).filter(|_| self.rng.next_f32() < probability).count() as i32
            }
        }
    }
    fn number_float(&mut self, provider: LootNumberProvider) -> f32 {
        match provider {
            LootNumberProvider::Constant(value) => value as f32,
            LootNumberProvider::Uniform { min, max } => {
                let (min, max) = (min as f32, max as f32);
                if min >= max {
                    min
                } else {
                    min + self.rng.next_f32() * (max - min)
                }
            }
            LootNumberProvider::Binomial { .. } => self.number_int(provider) as f32,
        }
    }
    fn table(&mut self, table: Table<'_>, outer: &[Functions<'_>], output: &mut Vec<Stack>) {
        let identity = table.identity();
        if !self.visited.insert(identity) {
            tracing::warn!("Detected recursive loot table");
            return;
        }
        let chain = chain(table.functions(), outer);
        for pool in table.pools() {
            self.pool(pool, &chain, output);
        }
        self.visited.remove(&identity);
    }
    fn pool(&mut self, pool: Pool<'_>, outer: &[Functions<'_>], output: &mut Vec<Stack>) {
        if !self.test(pool.condition()) {
            return;
        }
        let functions = chain(pool.functions(), outer);
        let (rolls, bonus) = pool.rolls();
        let rolls = self
            .number_int(rolls)
            .saturating_add((self.number_float(bonus) * self.params.luck).floor() as i32);
        for _ in 0..rolls {
            let mut candidates = Vec::new();
            for entry in pool.entries().iter() {
                self.expand(entry, &mut Vec::new(), &mut candidates);
            }
            candidates.retain(|candidate| candidate.entry.weight(self.params.luck) > 0);
            let Some(total) = candidates.iter().try_fold(0i32, |sum, candidate| {
                sum.checked_add(candidate.entry.weight(self.params.luck))
            }) else {
                tracing::warn!("Loot pool weights overflow");
                continue;
            };
            if candidates.is_empty() || total <= 0 {
                continue;
            }
            let selected = if candidates.len() == 1 {
                0
            } else {
                let mut pick = self.rng.next_bounded_i32(total);
                let Some(index) = candidates.iter().position(|candidate| {
                    pick -= candidate.entry.weight(self.params.luck);
                    pick < 0
                }) else {
                    continue;
                };
                index
            };
            let candidate = &candidates[selected];
            let mut entry_functions = chain(candidate.entry.functions(), &[]);
            entry_functions.extend(candidate.parents.iter().rev().copied());
            entry_functions.extend_from_slice(&functions);
            self.create(candidate, &entry_functions, output);
        }
    }
    fn expand<'a>(
        &mut self,
        entry: Entry<'a>,
        parents: &mut Vec<Functions<'a>>,
        output: &mut Vec<Candidate<'a>>,
    ) -> bool {
        if !self.test(entry.condition()) {
            return false;
        }
        if let Kind::Alternatives(children) | Kind::Group(children) | Kind::Sequence(children) =
            entry.kind()
        {
            let has_functions = !entry.functions().is_empty();
            if has_functions {
                parents.push(entry.functions());
            }
            let result = match entry.kind() {
                Kind::Alternatives(_) => children
                    .iter()
                    .any(|child| self.expand(child, parents, output)),
                Kind::Sequence(_) => children
                    .iter()
                    .all(|child| self.expand(child, parents, output)),
                Kind::Group(_) => {
                    let mut children = children.iter();
                    match (children.next(), children.next()) {
                        (None, _) => true,
                        (Some(first), None) => self.expand(first, parents, output),
                        (Some(first), Some(second)) => {
                            self.expand(first, parents, output);
                            self.expand(second, parents, output);
                            for child in children {
                                self.expand(child, parents, output);
                            }
                            true
                        }
                    }
                }
                _ => false,
            };
            if has_functions {
                parents.pop();
            }
            return result;
        }
        if matches!(entry.kind(), Kind::Tag(_, true) | Kind::Items(_, true)) {
            for name in entry.kind().items() {
                if let Some(item) = Item::from_registry_key(name.trim_start_matches("minecraft:")) {
                    output.push(Candidate {
                        entry,
                        item: Some(item),
                        parents: parents.clone(),
                    });
                }
            }
        } else {
            output.push(Candidate {
                entry,
                item: None,
                parents: parents.clone(),
            });
        }
        true
    }
    fn create(
        &mut self,
        candidate: &Candidate<'_>,
        functions: &[Functions<'_>],
        output: &mut Vec<Stack>,
    ) {
        if let Some(item) = candidate.item {
            self.emit(
                Stack {
                    item,
                    count: 1,
                    patch: Vec::new(),
                },
                functions,
                output,
            );
            return;
        }
        match candidate.entry.kind() {
            Kind::Item(name) => {
                if let Some(item) = Item::from_registry_key(name.trim_start_matches("minecraft:")) {
                    self.emit(
                        Stack {
                            item,
                            count: 1,
                            patch: Vec::new(),
                        },
                        functions,
                        output,
                    );
                }
            }
            Kind::Dynamic(name) => {
                if matches!(name, "minecraft:sherds" | "sherds")
                    && let Some(world) = self.params.world
                    && let Some(pos) = self.params.position
                    && let Some(entity) =
                        world.get_block_entity(&pumpkin_util::math::position::BlockPos::floored_v(
                            pos,
                        ))
                    && let Some(pot) = entity
                        .as_any()
                        .downcast_ref::<crate::block::entities::decorated_pot::DecoratedPotBlockEntity>()
                {
                    let decorations = pot.get_decorations();
                    for side in [
                        decorations.left,
                        decorations.back,
                        decorations.front,
                        decorations.right,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        self.emit(
                            Stack {
                                item: side.item,
                                count: i32::from(side.item_count),
                                patch: side.patch,
                            },
                            functions,
                            output,
                        );
                    }
                }
            }
            Kind::Tag(_, _) | Kind::Items(_, _) => {
                for name in candidate.entry.kind().items() {
                    if let Some(item) =
                        Item::from_registry_key(name.trim_start_matches("minecraft:"))
                    {
                        self.emit(
                            Stack {
                                item,
                                count: 1,
                                patch: Vec::new(),
                            },
                            functions,
                            output,
                        );
                    }
                }
            }
            Kind::Table(key) => self.named_table(key, functions, output),
            Kind::InlineTable(table) => self.table(table, functions, output),
            Kind::Empty | Kind::Alternatives(_) | Kind::Group(_) | Kind::Sequence(_) => {}
        }
    }
    fn named_table(&mut self, key: &str, functions: &[Functions<'_>], output: &mut Vec<Stack>) {
        if let Some(tables) = self.params.loot_tables {
            if let Some(table) = Identifier::parse(key)
                .ok()
                .and_then(|id| tables.get(&id.to_string()))
            {
                self.table(Table::Dynamic(table), functions, output);
            } else {
                tracing::warn!("Unknown loot table {key}");
            }
            return;
        }
        let handle = self
            .params
            .world
            .map_or_else(|| get_loot_table(key), |world| world.get_loot_table(key));
        if let Some(handle) = handle {
            match &handle {
                LootTableHandle::Static(table) => {
                    self.table(Table::Static(table), functions, output);
                }
                LootTableHandle::Dynamic(table) | LootTableHandle::Snapshot { table, .. } => {
                    self.table(Table::Dynamic(table), functions, output);
                }
            }
        } else {
            tracing::warn!("Unknown loot table {key}");
        }
    }
    #[allow(clippy::too_many_lines)]
    fn emit(&mut self, mut stack: Stack, functions: &[Functions<'_>], output: &mut Vec<Stack>) {
        for functions in functions {
            for (kind, condition, enchantment) in functions.iter() {
                if !self.test(condition) {
                    continue;
                }
                match kind.clone() {
                    LootFunctionKind::SetCount { count, add } => {
                        let count = self.number_int(count);
                        stack.count = if add {
                            stack.count.max(0).saturating_add(count)
                        } else {
                            count
                        };
                    }
                    LootFunctionKind::ApplyBonus(formula) => {
                        if self.params.tool.is_none() {
                            continue;
                        }
                        stack.count = apply_bonus_formula(
                            stack.count.max(0),
                            formula,
                            enchantment
                                .map_or(0, |name| super::tool_enchantment_level(self.params, name)),
                            self.rng,
                        );
                    }
                    LootFunctionKind::EnchantedCountIncrease { count, limit } => {
                        let level = enchantment.map_or(0, |name| {
                            super::attacker_enchantment_level(self.params, name)
                        });
                        if level > 0 {
                            let addition = (f64::from(level as f32 * self.number_float(count))
                                + 0.5)
                                .floor() as i32;
                            stack.count = stack.count.max(0).saturating_add(addition);
                            if limit > 0 {
                                stack.count = stack.count.min(limit);
                            }
                        }
                    }
                    LootFunctionKind::LimitCount { min, max } => {
                        let count = stack.count.max(0);
                        let min = min.map(|value| self.number_int(value));
                        let max = max.map(|value| self.number_int(value));
                        stack.count = match (min, max) {
                            (Some(min), Some(max)) => {
                                if count < min {
                                    min
                                } else {
                                    count.min(max)
                                }
                            }
                            (Some(min), None) => count.max(min),
                            (None, Some(max)) => count.min(max),
                            (None, None) => count,
                        };
                    }
                    LootFunctionKind::ExplosionDecay => {
                        if let Some(radius) = self.params.explosion_radius
                            && radius > 1.0
                        {
                            stack.count = (0..stack.count.max(0))
                                .filter(|_| self.rng.next_f32() <= 1.0 / radius)
                                .count() as i32;
                        }
                    }
                    LootFunctionKind::FurnaceSmelt => {
                        if stack.count <= 0 {
                            continue;
                        }
                        let (item, count) = smelt(stack.item, stack.count);
                        stack.item = item;
                        stack.count = count;
                    }
                    LootFunctionKind::SetStewEffect(effects) => {
                        if stack.item != &Item::SUSPICIOUS_STEW || effects.is_empty() {
                            continue;
                        }
                        let entry =
                            &effects[self.rng.next_bounded_i32(effects.len() as i32) as usize];
                        let duration = self.number_int(entry.duration);
                        let Some(effect) = StatusEffect::from_minecraft_name(&entry.effect) else {
                            continue;
                        };
                        let mut template = ItemStack::new(1, stack.item);
                        template.patch = std::mem::take(&mut stack.patch);
                        add_stew_effect(&mut template, effect, duration);
                        stack.patch = template.patch;
                    }
                    LootFunctionKind::ExplorationMap {
                        destination,
                        decoration,
                        zoom,
                        search_radius,
                        skip_existing_chunks: _,
                    } => {
                        use pumpkin_data::data_component::DataComponent;
                        use pumpkin_data::data_component_impl::{DataComponentImpl, MapIdImpl};
                        use pumpkin_data::map_decoration::MapDecorationType;
                        use pumpkin_util::math::position::BlockPos;

                        if stack.count <= 0 {
                            continue;
                        }
                        let (Some(world), Some(position)) =
                            (self.params.world, self.params.position)
                        else {
                            continue;
                        };
                        let origin = BlockPos::floored_v(position);
                        let Some(target) = destination
                            .iter()
                            .filter_map(|destination| {
                                crate::world::map::find_nearest_structure_for_destination(
                                    world,
                                    origin,
                                    destination,
                                    search_radius.max(0),
                                )
                            })
                            .min_by_key(|target| {
                                let dx = i64::from(target.0.x) - i64::from(origin.0.x);
                                let dz = i64::from(target.0.z) - i64::from(origin.0.z);
                                dx * dx + dz * dz
                            })
                        else {
                            continue;
                        };

                        let decoration_key =
                            decoration.strip_prefix("minecraft:").unwrap_or(&decoration);
                        let decoration_id = MapDecorationType::from_name(decoration_key)
                            .map_or(MapDecorationType::MANSION.id, |d| d.id)
                            as i32;
                        if let Some(map_id) = crate::world::map::create_exploration_map(
                            world,
                            target,
                            zoom,
                            decoration_id,
                        ) {
                            stack.patch.retain(|(id, _)| *id != DataComponent::MapId);
                            stack.patch.push((
                                DataComponent::MapId,
                                Some(MapIdImpl { id: map_id }.to_dyn()),
                            ));
                        }
                    }
                    LootFunctionKind::Discard => return,
                    LootFunctionKind::CopyComponents { include, exclude } => {
                        let live =
                            self.params
                                .world
                                .zip(self.params.position)
                                .and_then(|(world, pos)| {
                                    world.get_block_entity(
                                        &pumpkin_util::math::position::BlockPos::floored_v(pos),
                                    )
                                });
                        if let Some(entity) = self.params.block_entity.or(live.as_deref()) {
                            let mut source =
                                pumpkin_data::item_stack::ItemStack::new(1, stack.item);
                            entity.collect_pick_item_components(&mut source);
                            for (id, value) in source.patch {
                                if include.as_ref().is_none_or(|include| {
                                    include.iter().any(|name| name.as_ref() == id.to_name())
                                }) && !exclude.iter().any(|name| name.as_ref() == id.to_name())
                                    && let Some(value) = value
                                {
                                    set_patch_component(&mut stack.patch, id, value);
                                }
                            }
                        }
                    }
                    LootFunctionKind::SetComponents(components) => {
                        let template = format!(
                            "{{\"id\":\"minecraft:{}\",\"components\":{components}}}",
                            stack.item.registry_key
                        );
                        match serde_json::from_str::<
                            pumpkin_data::advancement_definition::ItemStackTemplate,
                        >(&template)
                        .map_err(|error| error.to_string())
                        .and_then(|template| template.to_item_stack())
                        {
                            Ok(source) => {
                                for (id, value) in source.patch {
                                    stack.patch.retain(|(existing, _)| *existing != id);
                                    stack.patch.push((id, value));
                                }
                            }
                            Err(error) => {
                                tracing::error!("Couldn't apply loot components: {error}");
                            }
                        }
                    }
                    LootFunctionKind::DiscardWithoutMapId => {
                        use pumpkin_data::data_component::DataComponent;
                        let has_map_id = stack
                            .patch
                            .iter()
                            .any(|(id, val)| *id == DataComponent::MapId && val.is_some());
                        if !has_map_id {
                            return;
                        }
                    }
                    LootFunctionKind::SetPotion(potion_name) => {
                        use pumpkin_data::data_component::DataComponent;
                        use pumpkin_data::data_component_impl::{
                            DataComponentImpl, PotionContentsImpl,
                        };
                        use pumpkin_data::potion::Potion;

                        let key = potion_name
                            .strip_prefix("minecraft:")
                            .unwrap_or(&potion_name);
                        if let Some(potion) = Potion::from_name(key) {
                            set_patch_component(
                                &mut stack.patch,
                                DataComponent::PotionContents,
                                PotionContentsImpl {
                                    potion_id: Some(i32::from(potion.id)),
                                    custom_color: None,
                                    custom_effects: Vec::new(),
                                    custom_name: None,
                                }
                                .to_dyn(),
                            );
                        }
                    }
                    LootFunctionKind::SetDamage { damage, add } => {
                        use pumpkin_data::data_component_impl::{DamageImpl, MaxDamageImpl};

                        let mut template = ItemStack::new(1, stack.item);
                        template.patch = std::mem::take(&mut stack.patch);
                        let max_damage = template
                            .get_data_component::<MaxDamageImpl>()
                            .map_or(0, |d| d.max_damage);
                        if max_damage > 0 {
                            let base = if add {
                                let cur = template
                                    .get_data_component::<DamageImpl>()
                                    .map_or(0, |d| d.damage);
                                1.0 - (cur as f32 / max_damage as f32)
                            } else {
                                0.0
                            };
                            let remaining = (self.number_float(damage) + base).clamp(0.0, 1.0);
                            let new_damage = ((1.0 - remaining) * max_damage as f32).floor() as i32;
                            template.set_data_component(DamageImpl { damage: new_damage });
                        }
                        stack.patch = template.patch;
                    }
                    LootFunctionKind::SetOminousBottleAmplifier(amplifier) => {
                        use pumpkin_data::data_component::DataComponent;
                        use pumpkin_data::data_component_impl::{
                            DataComponentImpl, OminousBottleAmplifierImpl,
                        };

                        let amp = self.number_int(amplifier).clamp(0, 4);
                        set_patch_component(
                            &mut stack.patch,
                            DataComponent::OminousBottleAmplifier,
                            OminousBottleAmplifierImpl { amplifier: amp }.to_dyn(),
                        );
                    }
                    LootFunctionKind::SetInstrument(options) => {
                        use pumpkin_data::data_component::DataComponent;
                        use pumpkin_data::data_component_impl::{
                            DataComponentImpl, InstrumentImpl,
                        };
                        use pumpkin_data::tag::{self, RegistryKey};

                        let mut instruments = Vec::new();
                        for option in options.iter() {
                            if let Some(raw_tag) = option.strip_prefix('#') {
                                let tag = if raw_tag.contains(':') {
                                    raw_tag.to_owned()
                                } else {
                                    format!("minecraft:{raw_tag}")
                                };
                                if let Some(values) =
                                    tag::get_tag_values(RegistryKey::Instrument, &tag)
                                {
                                    instruments.extend(values.iter().map(|name| {
                                        if name.contains(':') {
                                            (*name).to_owned()
                                        } else {
                                            format!("minecraft:{name}")
                                        }
                                    }));
                                }
                            } else {
                                instruments.push(if option.contains(':') {
                                    option.to_string()
                                } else {
                                    format!("minecraft:{option}")
                                });
                            }
                        }
                        if !instruments.is_empty() {
                            let instrument = instruments.swap_remove(
                                self.rng.next_bounded_i32(instruments.len() as i32) as usize,
                            );
                            set_patch_component(
                                &mut stack.patch,
                                DataComponent::Instrument,
                                InstrumentImpl {
                                    instrument: std::borrow::Cow::Owned(instrument),
                                }
                                .to_dyn(),
                            );
                        }
                    }
                    LootFunctionKind::SetName {
                        name,
                        is_translate,
                        target_item_name,
                    } => {
                        use pumpkin_data::data_component::DataComponent;
                        use pumpkin_data::data_component_impl::{
                            CustomNameImpl, DataComponentImpl, ItemNameImpl,
                        };
                        use pumpkin_util::text::TextComponent;

                        if target_item_name {
                            set_patch_component(
                                &mut stack.patch,
                                DataComponent::ItemName,
                                ItemNameImpl { name }.to_dyn(),
                            );
                        } else {
                            let component = if is_translate {
                                TextComponent::translate(name.into_owned(), [])
                            } else {
                                TextComponent::text(name.into_owned())
                            };
                            set_patch_component(
                                &mut stack.patch,
                                DataComponent::CustomName,
                                CustomNameImpl { name: component }.to_dyn(),
                            );
                        }
                    }
                    LootFunctionKind::CopyState { block, properties } => {
                        use pumpkin_data::data_component::DataComponent;
                        use pumpkin_data::data_component_impl::{
                            BlockStateImpl, DataComponentImpl,
                        };

                        let Some(state) = self.params.block_state else {
                            continue;
                        };
                        let actual_block = state.id.to_block();
                        let expected_block = block.strip_prefix("minecraft:").unwrap_or(&block);
                        if actual_block.name != expected_block {
                            continue;
                        }
                        let mut template = ItemStack::new(1, stack.item);
                        template.patch = std::mem::take(&mut stack.patch);
                        let mut copied: Vec<(
                            std::borrow::Cow<'static, str>,
                            std::borrow::Cow<'static, str>,
                        )> = template
                            .get_data_component::<BlockStateImpl>()
                            .map(|existing| existing.properties.to_vec())
                            .unwrap_or_default();
                        for prop_name in properties.iter() {
                            if let Some(prop) = actual_block
                                .property_values(state.id)
                                .find(|p| p.key_str() == prop_name.as_ref())
                            {
                                let key = std::borrow::Cow::Owned(prop.key_str().to_string());
                                let val = std::borrow::Cow::Owned(prop.value_str().to_string());
                                if let Some(existing) = copied.iter_mut().find(|(k, _)| *k == key) {
                                    existing.1 = val;
                                } else {
                                    copied.push((key, val));
                                }
                            }
                        }
                        if !copied.is_empty() {
                            set_patch_component(
                                &mut template.patch,
                                DataComponent::BlockState,
                                BlockStateImpl {
                                    properties: std::borrow::Cow::Owned(copied),
                                }
                                .to_dyn(),
                            );
                        }
                        stack.patch = template.patch;
                    }
                    LootFunctionKind::EnchantRandomly {
                        options,
                        only_compatible,
                    } => {
                        let is_book = stack.item == &Item::BOOK;
                        let candidates: Vec<&'static pumpkin_data::Enchantment> =
                            resolve_enchantment_options(&options)
                                .into_iter()
                                .filter(|enc| {
                                    is_book || !only_compatible || enc.can_enchant(stack.item)
                                })
                                .collect();
                        if candidates.is_empty() {
                            continue;
                        }
                        let enc =
                            candidates[self.rng.next_bounded_i32(candidates.len() as i32) as usize];
                        let level = 1 + self.rng.next_bounded_i32(enc.max_level.max(1));
                        apply_loot_enchantment(&mut stack, enc, level, false);
                    }
                    LootFunctionKind::EnchantWithLevels { levels, options } => {
                        use pumpkin_data::data_component_impl::EnchantableImpl;

                        let mut template = ItemStack::new(1, stack.item);
                        template.patch = std::mem::take(&mut stack.patch);
                        let enchantability = template
                            .get_data_component::<EnchantableImpl>()
                            .map_or(0, |e| e.value);
                        stack.patch = template.patch;
                        if enchantability <= 0 {
                            continue;
                        }
                        let base_cost = self.number_int(levels);
                        let mut level = base_cost
                            + 1
                            + self.rng.next_bounded_i32(enchantability / 4 + 1)
                            + self.rng.next_bounded_i32(enchantability / 4 + 1);
                        let bonus = (self.rng.next_f32() + self.rng.next_f32() - 1.0) * 0.15;
                        level = ((level as f32 + level as f32 * bonus).round() as i32).max(1);

                        let is_book = stack.item == &Item::BOOK;
                        let mut available: Vec<(&'static pumpkin_data::Enchantment, i32)> =
                            resolve_enchantment_options(&options)
                                .into_iter()
                                .filter(|enc| is_book || enc.can_enchant(stack.item))
                                .filter_map(|enc| {
                                    (1..=enc.max_level)
                                        .rev()
                                        .find(|&cand_level| {
                                            (enc.min_cost.calculate(cand_level)
                                                ..=enc.max_cost.calculate(cand_level))
                                                .contains(&level)
                                        })
                                        .map(|cand_level| (enc, cand_level))
                                })
                                .collect();
                        if available.is_empty() {
                            continue;
                        }

                        let mut chosen = Vec::new();
                        while !available.is_empty() {
                            let total_weight: i32 =
                                available.iter().map(|(enc, _)| enc.weight).sum();
                            if total_weight <= 0 {
                                break;
                            }
                            let mut roll = self.rng.next_bounded_i32(total_weight);
                            let idx = available
                                .iter()
                                .position(|(enc, _)| {
                                    roll -= enc.weight;
                                    roll < 0
                                })
                                .unwrap_or(0);
                            let (enc, enc_level) = available[idx];
                            chosen.push((enc, enc_level));
                            if self.rng.next_bounded_i32(50) > level {
                                break;
                            }
                            available.retain(|(cand, _)| cand.are_compatible(enc));
                            level /= 2;
                        }
                        for (enc, enc_level) in chosen {
                            apply_loot_enchantment(&mut stack, enc, enc_level, false);
                        }
                    }
                    LootFunctionKind::SetEnchantments { enchantments, add } => {
                        for (name, level_provider) in enchantments.iter() {
                            let Some(enc) = pumpkin_data::Enchantment::from_name(name.as_ref())
                            else {
                                continue;
                            };
                            let delta = self.number_int(*level_provider);
                            apply_loot_enchantment(&mut stack, enc, delta, add);
                        }
                    }
                }
            }
        }
        output.push(stack);
    }
}

fn set_patch_component(
    patch: &mut Vec<(
        pumpkin_data::data_component::DataComponent,
        Option<Box<dyn pumpkin_data::data_component_impl::DataComponentImpl>>,
    )>,
    key: pumpkin_data::data_component::DataComponent,
    value: Box<dyn pumpkin_data::data_component_impl::DataComponentImpl>,
) {
    patch.retain(|(id, _)| *id != key);
    patch.push((key, Some(value)));
}

fn resolve_enchantment_options(
    options: &[std::borrow::Cow<'static, str>],
) -> Vec<&'static pumpkin_data::Enchantment> {
    use pumpkin_data::Enchantment;
    use pumpkin_data::tag::{self, RegistryKey};

    if options.is_empty() {
        return Enchantment::ALL.to_vec();
    }
    let mut result = Vec::new();
    for entry in options {
        if let Some(raw_tag) = entry.strip_prefix('#') {
            let tag_key = if raw_tag.contains(':') {
                raw_tag.to_string()
            } else {
                format!("minecraft:{raw_tag}")
            };
            if let Some(names) = tag::get_tag_values(RegistryKey::Enchantment, &tag_key) {
                for name in names {
                    if let Some(enc) = Enchantment::from_name(name) {
                        result.push(enc);
                    }
                }
            }
        } else if let Some(enc) = Enchantment::from_name(entry.as_ref()) {
            result.push(enc);
        }
    }
    result
}

fn apply_loot_enchantment(
    stack: &mut Stack,
    enchantment: &'static pumpkin_data::Enchantment,
    level: i32,
    add: bool,
) {
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::{
        DataComponentImpl, EnchantmentsImpl, StoredEnchantmentsImpl,
    };

    if stack.item == &Item::BOOK {
        stack.item = &Item::ENCHANTED_BOOK;
    }
    let use_stored = stack.item == &Item::ENCHANTED_BOOK;
    let mut template = ItemStack::new(1, stack.item);
    template.patch = std::mem::take(&mut stack.patch);

    let mut list: Vec<(&'static pumpkin_data::Enchantment, i32)> = if use_stored {
        template
            .get_data_component::<StoredEnchantmentsImpl>()
            .map(|c| c.enchantment.to_vec())
            .unwrap_or_default()
    } else {
        template
            .get_data_component::<EnchantmentsImpl>()
            .map(|c| c.enchantment.to_vec())
            .unwrap_or_default()
    };

    if let Some(existing) = list.iter_mut().find(|(enc, _)| *enc == enchantment) {
        let next = if add { existing.1 + level } else { level }.clamp(0, 255);
        if next <= 0 {
            list.retain(|(enc, _)| *enc != enchantment);
        } else {
            existing.1 = next;
        }
    } else {
        let next = level.clamp(0, 255);
        if next > 0 {
            list.push((enchantment, next));
        }
    }

    if use_stored {
        set_patch_component(
            &mut template.patch,
            DataComponent::StoredEnchantments,
            StoredEnchantmentsImpl {
                enchantment: std::borrow::Cow::Owned(list),
            }
            .to_dyn(),
        );
    } else {
        set_patch_component(
            &mut template.patch,
            DataComponent::Enchantments,
            EnchantmentsImpl {
                enchantment: std::borrow::Cow::Owned(list),
            }
            .to_dyn(),
        );
    }
    stack.patch = template.patch;
}

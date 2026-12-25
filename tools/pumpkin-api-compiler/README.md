# Pumpkin Plugin API Compiler

Pumpkin defines its plugin API in Rust. The compiler reads functions marked with `#[api]` in [pumpkin-plugin-host](../../crates/pumpkin-plugin-host) and event definitions in Pumpkin's core. It generates the WIT interfaces, host glue, and checked-in SDK bindings.

Plugins built against older, supported API versions can run on the same server. The compiler uses frozen contracts and migration rules to generate adapters for those plugins. Changes that need custom behavior are handled in Rust.

Cargo runs the compiler when you build the host. If you're changing the API, run this check from the repository root before opening a PR.

```sh
cargo run --locked -p pumpkin-codegen -- api check
```

## Declaring resources and imports

Each public host module contributes to the interface named by its module name in
kebab case. Set `API_INTERFACE` when several modules implement the same interface.
The compiler indexes their declarations together before it reads signatures.

Use `#[api(resource)]` on an inherent impl. The Rust type supplies the resource
name, so `impl CommandNode` declares `command-node`. Use `name` when the Rust
receiver has a different name. For a mapped resource, the public alias names the
stored Rust type used in signatures. The view implements the methods.

```rust
pub type ContainerBlockEntity = Container;

#[repr(transparent)]
#[derive(RefCast)]
pub struct ContainerBlockEntityView(pub ContainerBlockEntity);

#[api(resource, name = "container-block-entity", mapped)]
impl ContainerBlockEntityView {
    // Public methods become WIT resource methods.
}
```

The plain alias matches the local resource by its kebab-case name. Keep it when
records, variants or functions need the underlying handle. An owned handle
transfers ownership, including inside a list or option. A parameter such as
`&ContainerBlockEntity` borrows the handle for the call. Mapped views retain
their existing `RefCast` and borrowed conversion implementations.

A resource already declared in a handwritten WIT prefix can have a backing alias
without a generated impl. Use `#[api(resource)] pub type SimulatedPlayer = SimulatedPlayerHandle;`
only in that case. The compiler checks the resource against the resolved package.

Use `import` for a type from another interface. The source declaration determines
whether the compiler generates resource-table access or a value conversion.

```rust
#[api(import = "inventory")]
pub type Inventory = InventoryProvider;

#[api(import = "common", name = "nbt-tree")]
pub type NbtOutput = crate::item_stack::NbtOutput;

#[api(import = "world", name = "world", alias = "dimension")]
pub type Dimension = Arc<World>;
```

`name` selects the source WIT type when the Rust spelling differs. `alias`
renames it in the consuming WIT interface. The last example corresponds to
`use %world.{%world as dimension};`. A handle keeps its original owner even
when renamed. Local handles need no WIT `use`.

Value imports reuse existing `From` implementations. Put `generate_from` on one
import to generate both directions for a matching enum. Use `structural` for
record layout checks and `mapped` for custom adapters. For two Rust enums with
matching unit variants, use `#[api(mirror = BossbarColor)]`.

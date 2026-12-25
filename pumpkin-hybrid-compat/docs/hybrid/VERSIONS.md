# Versiones de Minecraft por instancia

Una instancia es de la versión de Minecraft para la que están hechos sus mods, como un servidor de mods Java. El lanzador la elige de sus mods ([instancias de 1.21.1](AOT.md#instancias-de-mods-para-minecraft-1211)). Para esa instancia, el servidor es de esa versión: su contenido, sus formatos de datos, su API para los mods y su protocolo. Los mods no se convierten a otra versión.

## Diseño

- **Una base.** El motor y el host son los de 26.3, la versión nativa. Una instancia 26.3 funciona igual que antes.
- **Un perfil por versión, hecho de diferencias.** Una versión se describe por lo que la separa de la base: contenido, formatos de datos, nombres de la API y protocolo. Todo lo demás se comparte: mundo, ticks, física, IA, red, plugins y compilador.
- **Las diferencias se generan.** `tools/version_diff.py` las mide desde fuentes oficiales: el servidor de cada versión, comprobado con el SHA-1 de Mojang, su generador de datos (`--reports --server`) y su mapeo de Mojang. Añadir una versión cercana es ejecutar la herramienta y cubrir lo que salga.
- **Cada perfil se comprueba contra su servidor real**, como 26.3 se comprueba contra Fabric, NeoForge y Paper.

```bash
python3 tools/version_diff.py generate 1.21.1 <dir>/1.21.1
python3 tools/version_diff.py generate 26.3 <dir>/26.3
python3 tools/version_diff.py diff <dir>/26.3 <dir>/1.21.1 <dir>/catalog.json
python3 tools/version_diff.py api <dir>/26.3 <dir>/1.21.1 <mapeo de servidor de Mojang 1.21.1> <dir>/api.json
```

## De 26.3 a 1.21.1 (03-12-2026)

Medido con los servidores oficiales de las dos versiones.

| Ámbito | Diferencia |
| --- | --- |
| Registros | 82 de los 95 de 26.3 cambian sus entradas. 30 registros no existen en 1.21.1 (variantes de animales y sus sonidos, diálogos, `timeline`, `world_clock`, comercios de aldeanos, `trial_spawner`…). 13 existen solo en 1.21.1 (`armor_material`, `instrument`, `worldgen/carver`, `worldgen/feature`, `worldgen/material_rule`…). |
| Bloques | 227 bloques de 26.3 no existen en 1.21.1. `minecraft:chain` solo existe en 1.21.1 (26.3 lo llama `iron_chain`). El bloque musical tiene en 26.3 cuatro instrumentos más. 26 684 estados en 1.21.1 frente a 35 723. |
| Ítems | 326 ítems de 26.3 no existen en 1.21.1. `minecraft:chain` solo existe en 1.21.1. |
| Comandos | 11 comandos solo en 26.3 (`dialog`, `waypoint`, `rotate`, `test`, `version`…). Las reglas de `/gamerule` tenían otros nombres antes de 1.21.11 (`doMobSpawning` es `spawn_mobs`) y tres dicen lo contrario o cambian de tipo (`disableRaids`, `disableElytraMovementCheck`, `doFireTick`). |
| Paquetes | 5 grupos distintos; los traduce el traductor de protocolo. |
| Datos | 17 tipos de datos comunes cambian de formato. Por ejemplo, en las recetas 1.21.1 escribe los ingredientes como `{"item": …}` o `{"tag": …}` y 26.3 como texto. Las tablas de botín, los avances (predicados), los encantamientos, los biomas, las estructuras y el ruido también cambian. Además, 26.3 tiene tipos de datos que 1.21.1 no tiene. |
| API de Minecraft | 6 148 clases en 1.21.1 y 7 762 en 26.3. 4 944 son comunes; de ellas, 2 158 cambian algún miembro. Hay 419 clases que solo cambiaron de paquete, como `net/minecraft/Util` → `net/minecraft/util/Util`. Las clases renombradas, como `ResourceLocation` → `Identifier`, se tratan en el perfil de API. De lo que usa el código de Cobblemon, el 87 % de las clases y de los métodos es igual en las dos versiones. |

## Etapas del perfil 1.21.1

1. Catálogo de diferencias: hecho, `tools/version_diff.py`.
2. Instancia 1.21.1 sin mods: contenido, datos y generación de mundo de 1.21.1, comparada con un servidor 1.21.1 real.
3. API 1.21.1 para los mods: el host sirve los nombres de 1.21.1 a partir de las tablas generadas. En marcha, ver abajo.
4. Ganchos de mixins y modelo de entidades que piden los mods (Cobblemon).
5. Sincronización de registros de Fabric con clientes 1.21.1 con mods: parte de la [fila 14](PLAN-14.md).
6. El modpack de Cobblemon con el cliente del modpack y plugins Bukkit en la misma instancia.

## Nombres de la API de 1.21.1 en el host

El host sirve Minecraft con los nombres de 26.3. El código de una instancia 1.21.1 llama con los de 1.21.1: `ResourceLocation.fromNamespaceAndPath` en vez de `Identifier.fromNamespaceAndPath`. Los identificadores *intermediary* de Fabric no cambian entre versiones, así que unen los nombres de Mojang de 1.21.1 con los de 1.21.11. 1.21.11 es la última versión con intermediary, y 26.3 conserva sus nombres. `remap::ApiBridge` cruza el intermediary y el mapeo de Mojang de las dos versiones (`mappings-artifacts.lock`) y guarda solo lo que cambió. Son 3 945 renombres, 714 de ellos de clases.

El lanzador escribe la tabla en `.aot-cache/api/1.21.1.tsv` y se la pasa al host con `PUMPKIN_HYBRID_API`. Al cargar un módulo, el host traduce cada hueco (`host.tsv`) de la tabla: métodos, lecturas y escrituras de campos, y estáticos. Los mods no se modifican: su código sigue llamando con los nombres de 1.21.1. Una instancia 26.3 no tiene tabla.

Con la tabla, la inicialización de Cobblemon 1.8.4 pasa de `ResourceLocation` a sus 110 `TagKey` de ítems.

## Scripts de GraalVM: Pokémon Showdown

Cobblemon simula los combates con Pokémon Showdown, un programa de JavaScript que ejecuta con GraalJS (`GraalShowdownService`) en un hilo propio (`ShowdownThread`). El servidor provee la API `org.graalvm.polyglot` aunque el mod traiga GraalVM: el grupo no compila esa copia, y el host sirve `Context`, `Context$Builder`, `Value`, `HostAccess` y `PolyglotAccess` sobre un QuickJS embebido (`server_mixins/polyglot.rs`, rquickjs).

- Cada `Context` es un contexto de QuickJS con el `require` de CommonJS de GraalJS: `js.commonjs-require-cwd` y `js.commonjs-core-modules-replacements`.
- Después de cada `eval` y cada `execute`, el contexto ejecuta sus tareas pendientes. Así el flujo asíncrono de un combate avanza dentro de la llamada.
- Los objetos del mod llegan al script con sus métodos `@HostAccess.Export`. El compilador los exporta (`mixins::script_exports`) y el script los llama a través del módulo.

El Showdown que trae Cobblemon 1.8.4 carga en QuickJS en 0,7 s, con 1 420 especies y 952 movimientos. Se comparó con Node un combate de semilla fija: los dos registros son iguales línea a línea (70 líneas, mismo ganador y mismos PP).

Modelos nuevos del compilador para esto:

- **`Thread`.** `start()` ejecuta `run()` hasta el final, que es lo que ve `ShowdownThread.launch` (`start()` seguido de `latch.await()`). Un hilo que nunca acaba detendría la llamada que lo arranca.
- **`CountDownLatch`.**
- **`new LinkedList()`.** Es la `LinkedListBase` de la biblioteca, que ahora también es una `Queue`.

Con la traza, un `<clinit>` que lanza una excepción se nombra en el arranque (`INITFAILED … SITE n status s`).

La inicialización de Cobblemon llega ahora a `BestSpawnerConfig.<clinit>`. Ahí falla `GsonBuilder.registerTypeAdapter(SpawnablePositionType.class, …)`: el modelo de Gson es el de las configuraciones, y una clase no es todavía un `java.lang.reflect.Type`.

## Gson completo, con la reflexión resuelta al compilar

Cobblemon hace 948 llamadas a Gson, sobre unos 85 miembros: árboles `JsonElement`, `GsonBuilder.registerTypeAdapter` con sus `JsonDeserializer`, contextos, `TypeToken` y la deserialización reflexiva de sus clases de datos.

Compilar el Gson 2.10.1 real que trae el servidor 1.21.1 obliga a modelar reflexión general, `AbstractMap`, fechas y literales de clases del JDK (578 sitios). Por eso el modelo de Gson del compilador crece hasta esa superficie y escribe la reflexión al compilar.

- **El árbol.** `JsonElement`, `JsonObject`, `JsonArray`, `JsonPrimitive` y `JsonNull`, con la semántica de Gson: un número leído guarda su texto, como `LazilyParsedNumber`, y un arreglo de un elemento responde como ese elemento. `JsonParser` lee con la tolerancia de `parseString`: comentarios, nombres sin comillas y comas finales.
- **`Gson` y `GsonBuilder`.** Primero los adaptadores registrados para el tipo exacto (el último registrado manda), luego las fábricas y luego los tipos propios: árbol, cadenas, números, booleanos, listas, conjuntos y mapas con los tipos de sus elementos, enums por nombre y las clases del JAR. También están la política de nombres, las estrategias de exclusión, `@Expose`, el formato con sangría y el escape HTML. Un número sin tipo es un `Double`, como en el `ObjectTypeAdapter` de Gson.
- **La vinculación, escrita al compilar (`mixins::gson_bindings`).** Se vinculan las clases que un literal nombra en un método que usa Gson, las anotadas, los argumentos de los `TypeToken` anónimos y, por clausura, los tipos de sus campos (genéricos incluidos) y sus superclases.
  - **Métodos por clase.** Cada clase vinculada recibe `gson$fill` y `gson$dump`. Cada campo pasa por `Gson.readField` y `writeField` con su tipo genérico como constante (`GsonType`) y su `@SerializedName`.
  - **`GsonBindings`.** `read` crea el objeto con su constructor sin argumentos, o sin constructor como el `UnsafeAllocator` de Gson (es el caso de una data class de Kotlin). `write`, `constant` y `constantName` completan la vinculación.
  - **`TypeToken` anónimos.** Cada uno recibe `pumpkin$type`, su argumento de tipo.
- **Clases del JDK como `Type`.** `Class` implementa `java.lang.reflect.Type`. `List`, `Map`, `Set`, `Collection`, `Object` y los tipos en caja tienen objeto `Class` para los literales.

Comparado con Gson 2.10.1 real en la JVM (`.local/claude-mv/gson/check.sh`), coinciden 16 de 16 pruebas:

- árbol y texto;
- adaptador y contexto con tipo genérico;
- clases anidadas, enum, mapa y `TypeToken`;
- campos heredados con `@SerializedName`;
- clase sin constructor vacío;
- `null` sobre un primitivo;
- política de nombres y exclusiones;
- escritura con sangría y escape HTML;
- números.

Los mods de 26.3 que usaban el modelo anterior siguen igual: FallingTree 6/6, Starter Kit 5/5, First Join Message 24/24 y Flat Savanna con las mismas alturas (6356 de 6400).

**Hilos.** `start()` deja el hilo pendiente y `join()` lo ejecuta. Un método que arranca un hilo y lo espera en el mismo método (`CountDownLatch.await` o `join`, como `ShowdownThread.launch`) lo ejecuta al arrancarlo (`mixins::awaited_threads`). Un hilo que nadie espera no corre: es el caso de las descargas de traducciones de Collective, que antes bloqueaban el tick.

Las trazas `PUMPKIN_AOT_TRACE_ENTER` (cada llamada al módulo y cada hueco del host al empezar) y `SKIPPED` (el estado crudo de un caso omitido en el arnés) ayudan a encontrar bloqueos y rechazos.

## La inicialización de Cobblemon, pieza a pieza

Con Gson modelado, la inicialización de Cobblemon pasa por sus `<clinit>` y llega al registro de contenido. Lo que hizo falta, con cada pieza comprobada contra la JVM:

- **La jerarquía de tipos del servidor.** Un cast o un `instanceof` hacia un tipo de Minecraft necesita sus superinterfaces: `ResourceManagerReloadListener` extiende `PreparableReloadListener`. El lanzador la saca del JAR oficial del servidor de la versión (en el lock con su SHA-256), nombrada con el mapeo de Mojang (`remap::hierarchy_tsv`). La guarda en `.aot-cache/hierarchy/<versión>.tsv` y se la pasa al compilador (`PUMPKIN_HYBRID_HIERARCHY`, que entra en la identidad de la caché). Son 6 148 clases en 1.21.1. Una instancia 26.3 no tiene tabla.
- **El `values()` de los enums de Kotlin.** Kotlin clona `$VALUES` con `Object.clone()` y un cast al arreglo; la llamada pasa a nombrar el tipo del arreglo, como en javac (`mixins::object_array_clones`). En Cobblemon son 224 sitios.
- **`EnumSet`.** `allOf`, `of` y `noneOf` dan conjuntos en orden de ordinal (`EnumSets`), ya no una lista.
- **`ConcurrentHashMap` y `ConcurrentMap`.** Campos, parámetros y resultados con esos tipos pasan a `HashMap` y `Map`.
- **`Collections`.** `singleton`, `singletonMap`, `unmodifiableCollection`, `reverse`, `sort` y `addAll` (`CollectionsOf`).
- **Orden natural.** `Comparator.naturalOrder`, `reverseOrder` y `Collections.sort` comparan las cajas y las cadenas por su valor.
- **Codecs inertes.** Un codec de DataFixerUpper o de Minecraft que ningún modelo sirve se construye como un objeto inerte: Cobblemon los crea en sus `<clinit>`. Codificar o decodificar con él queda sin servir y el log lo nombra.
- **Registros sin modelo.** `Registry.register` en un registro del que el servidor no toma contenido de mods (tipos de receta, partículas, estadísticas…) devuelve el valor, como Minecraft, y el log nombra el registro. Los sonidos de un mod y los componentes con un codec desconocido se quedan en el mod.

Después, ya dentro del registro de contenido:

- **Pruebas de tipo de interfaces del mod.** Una interfaz del mod que solo implementan clases alojadas (`BagItemLike`) se prueba en el servidor: el compilador emite `instanceof.hosted`, el módulo escribe `hosted.tsv` (cada clase alojada con su superclase y sus interfaces) y el host responde con la clase de su objeto y la jerarquía del servidor. Los bloques e ítems del mod responden así a `instanceof`.
- **Accesores e invocadores de clases del servidor** (`@Accessor`, `@Invoker`). Se resuelven al compilar, como hace Mixin al cargar (`mixins::server_accessors`): una llamada a través de la interfaz pasa a ser el acceso o la llamada real en la clase objetivo, que el host sirve. Los estáticos y los constructores invocados reciben cuerpo en la propia interfaz, y los casts a la interfaz pasan a la clase objetivo. Con `PUMPKIN_AOT_SKIP_MIXINS` se omiten solo las inyecciones; estas interfaces se conservan.
- **Métodos largos.** El límite pasa de 4 096 a 32 768 instrucciones: el registro de bloques de Cobblemon tiene unas 6 000.
- **Bloques.** Cualquier constructor de un bloque vanilla, y la llamada al constructor del padre de una subclase del mod, toma sus `Properties` esté donde esté entre los argumentos (vallas, puertas, escaleras, carteles). También están las fábricas privadas de `Blocks` (`log`, `leaves`, `woodenButton`, `flowerPot`), `defaultMapColor`, `ofFullCopy` de un bloque del mod y las propiedades `instrument`, `noCollission` y `offsetType`.
- **Constantes y objetos del servidor sin modelo.** Una constante de una clase del servidor de su propio tipo (`NoteBlockInstrument.BASEDRUM`) es un objeto con identidad. Los objetos inertes (sonidos, tipos de madera, proveedores de valores) pasan la prueba de tipo que espera el mod. El constructor del padre de un objeto alojado sin modelo (un `TreeGrower`) se acepta.

Pendiente en esta fase:

- **Datos y paquetes.** Los datos de Cobblemon (especies…) no se cargan, porque los lectores de recarga de `SERVER_DATA` son inertes. Los codecs inertes no codifican.
- **`compareTo` sobre una caja.** Una llamada directa a `Comparable.compareTo` sobre un tipo en caja, desde el código del mod, no se sirve.

Después, el registro completo de bloques, ítems y entidades:

- **Estados de los bloques del mod.**
  - Las propiedades vanilla se toman de los datos de bloques vanilla: los `FACING` de un dispensador o un horno, `AXIS`, `AGE_*`, `HALF`, `FACE`… y las de una clase como `CropBlock.AGE`.
  - El `createBlockStateDefinition` de 50 clases vanilla se resuelve igual.
  - Las propiedades `EnumProperty` de enums del mod funcionan: el compilador exporta `values()` y `getSerializedName()` de los enums que son `StringRepresentable`.
  - `stateDefinition.any()`, `getPossibleStates()` (ordenados por nombre, como vanilla) y `setValue` sirven para cualquier valor.
- **Registro directo.** `Registry.register(BuiltInRegistries.BLOCK, …)` de un mod Fabric registra el bloque en Pumpkin con sus estados y propiedades; antes se quedaba en el mod. Lo mismo para sus `BlockItem` (también los de clase propia, `SignItem`, `HangingSignItem` e `ItemNameBlockItem`) y los `BlockEntityType.Builder`.
- **Entidades.** `EntityType.Builder`, su registro, `AttributeSupplier`, `FabricDefaultAttributeRegistry`, `SynchedEntityData.defineId` y `MobEffectInstance`.
- **Compilador.**
  - `invokespecial` exacto en clases alojadas, también `Interface.super.m()`.
  - El `<clinit>` de las interfaces con métodos por defecto se inicializa con cada clase que las implementa (JLS 12.4.2).
  - Se exportan las lambdas de los mods Fabric instalados.
  - El literal de clase de una clase alojada lo sirve el servidor.
  - Una prueba de tipo con una interfaz del JDK que implementan clases del servidor (`Comparable`, `Iterable`) se resuelve con la jerarquía oficial.
  - `new HashMap(map)` y `new LinkedHashMap(map)`.
  - Colecciones con doble llave (`new HashMap<>() {{ put(…); }}`).
- **Guava.**
  - Modelos de `ImmutableSet`, `ImmutableMap`, `HashBiMap`, `HashBasedTable`, `ArrayListMultimap`, `Lists`, `Sets`, `ThreadFactoryBuilder`, `CacheBuilder` y `UnmodifiableIterator`.
  - Comparados con Guava 33.6 real en `.local/claude-mv/guava`: 15 de 15 casos iguales (incluye doble llave, copia en escritura y literales de interfaz).
- **Más compilador.**
  - Clases que extienden una colección del JDK sin campos ni métodos propios (doble llave).
  - `CopyOnWriteArrayList` y `CopyOnWriteArraySet` pasan a `ArrayList` y `LinkedHashSet`, porque el módulo atiende una llamada a la vez.
  - El literal de clase de una interfaz del mod tiene su `Class`, y también el de una clase del JAR que solo nombra un literal.
  - Las llamadas por `Map` sobre un objeto del servidor van al servidor, como las de `List`, `Collection` y `Set`.
  - `FileReader` y `FileWriter` son modelos cuando el mod usa los flujos de `java.io` del frontend; antes eran del servidor y no casaban con su `Reader`.
- **Más host.**
  - `CompletableFuture` síncrono para los futuros de un mod (`futures.rs`), probado sin el servidor.
  - Objetos alojados genéricos para clases del mod sobre una clase del servidor sin modelo: un *feature*, un tipo de partícula… (`hosted_objects.rs`).
  - Estilo de texto mínimo. El texto no guarda su estilo: es un `shortcut` hasta tener `TextComponent`.
  - Constantes `Holder` (`Potions.WATER`, `MobEffects.*`).
  - Registros nombrados como su campo.
  - `MenuType.register` y los serializadores de datos de entidad.
- **Fabric.**
  - `START_SERVER_TICK` y `END_SERVER_TICK` se disparan desde el tick de Pumpkin. Otros eventos se guardan sin dispararse todavía.
  - Los tipos de paquete y los receptores de red se guardan para la etapa de red.
  - Puntos de interés, oficios, profesiones, reglas de juego y tipos de argumento.

## Arranque diagnóstico de Cobblemon 1.8.4 (etapa 1, 11-12-2026)

Con `PUMPKIN_AOT_SKIP_MIXINS=1` y `PUMPKIN_AOT_SKIP_DATA=1` (`cob-boot.sh`), el arranque diagnóstico de Cobblemon 1.8.4 sobre Pumpkin 1.21.1 completa `FabricBootstrap.onInitialize()`, registra sus comandos en `CobblemonCommands.register()`, arranca los ticks (`FABRIC_EXPERIMENT_READY`) y termina limpiamente con `stop` (`exit=0`).

- **Compilador y modelos del JDK.**
  - Flujos y archivos del host (`HostFiles`, extracción ZIP con `ZipInputStream`/`ZipEntry`, `InputStream`, `OutputStream`, `InputStreamReader`, `OutputStreamWriter`, `BufferedReader`, `BufferedWriter`, `StringWriter`) para leer configuraciones y recursos dentro de los JAR.
  - Subclases y vistas de colección: `HashMapBase` (`EntityCallbacks`) respetando las colecciones de doble llave, `WeakHashMap` sobre `HashMap`, `List.subList`, `ConcurrentHashMap.forEachValue` (`Maps`), `Predicate.{and,or,negate}` (`Lists`) y lectura de lambdas crudas desde `GeneralModule::raw_lambda`.
  - Utilidades varias: `DecimalFormat(String)` y `format(Object)`, `InertExecutor` y fábricas de `Executors`, `Box.hashCode`, `Integer`/`Long.compareUnsigned`, `Math.toRadians`/`toDegrees`, y lecturas ELF sin alinear para símbolos del módulo.
- **Host de experimentos y Fabric.**
  - Red de mods: `CustomPacketPayload$Type` y `StreamCodec.{of,ofMember}` registran los 162 paquetes S2C, 75 C2S y 75 receptores de Cobblemon.
  - Comandos y ciclo de vida: `CommandRegistrationCallback` con `CommandBuildContext` (`RegistryAccess`), árbol de nodos Brigadier (`CommandNode`, descomposición recursiva de `RequirementCall`, tipos de argumento), `MinecraftServer.getPlayerList`, `PlayerList`, `TextColor`, `PackType` con identidad distinta, `ResourceManagerHelperImpl`, `DecoratedPotPattern`, `Activity`, `SensorType`, `MemoryModuleType` y `BiomeModifications.addFeature`.
  - Propiedades de bloques en el host: `BlockState.{hasProperty,getValue,setValue}` resuelve también `Object::ModProperty` (como `RedstoneWireBlock.POWER`).

Comprobado sin romper 26.3: Alternate Current 140/140 (frío y caliente), First Join Message 24/24, XP Tome 15/15, FallingTree 6/6, Starter Kit 5/5 y alturas de Flat Savanna (6356/6400). Queda fuera de esta etapa `ServerStarting` en `CobblemonStructures.registerJigsaws` (`RegistryAccess$Frozen.registryOrThrow`), que depende de los datos de la etapa 2.

## `BlockStateId` de 32 bits opcional (`wide-block-state-ids`, etapa 2A, 11-12-2026)

Para modpacks grandes que superan los 65 536 estados de bloque totales (35 723 de 26.3 más los ~30 600 de Cobblemon 1.8.4), `pumpkin-data` y el host añaden la feature de Cargo `wide-block-state-ids`, desactivada por defecto:

- **Parche del motor (`docs/hybrid/experiments/wide-block-state-ids.patch`, aplicado en `tools/build-content-host.sh`).** Introduce `RawBlockStateId` (`u16` por defecto; `u32` con `wide-block-state-ids`) y `STATE_ID_SPACE = 1 << 20` en `pumpkin-data` (`block_state.rs`, `block_registry.rs`, `client_states.rs`, `blocks.rs`, `fluid.rs`, `generated/block.rs` sin regenerar), añade modos binarios 3–5 en `pumpkin-world/src/chunk/palette.rs` cuando una sección contiene estados > `u16::MAX`, evita truncamientos al leer paletas NBT (`pumpkin-world/src/chunk/format/mod.rs`) y adapta `pumpkin-protocol` y los envíos de estados en `pumpkin-core`.
- **Host de experimentos.** Todos los almacenes de id crudo de estado en `cooking-pot-world` usan `RawBlockStateId` / `as_raw()` / `BlockStateId::from_raw()`.
- **Comprobado con la feature desactivada y activada:**
  - `pumpkin-data --lib`: 136/136 desactivada; 137/137 activada (incluye `wide_state_ids_past_u16_max`).
  - `pumpkin-world --lib palette`: 17/17 desactivada y 17/17 activada.
  - Regresiones 26.3 (desactivada y activada): First Join Message 24/24, Alternate Current 140/140 (frío y caliente) y XP Tome 15/15 (frío y caliente).
  - Arranque diagnóstico de Cobblemon (`cob-boot.sh` con `--features wide-block-state-ids`): `FABRIC_EXPERIMENT_READY`, `exit=0` y 0 errores de capacidad (`OutOfStateIds` / `Full` / `queda solo en el mod`), quedando registrados todos los bloques y estados de Cobblemon.

## Carga real de datos de Cobblemon 1.8.4 (sin `PUMPKIN_AOT_SKIP_DATA`, etapa 2B, 11-12-2026)

El arrancador y el host cargan ahora los datos reales de mundo, recetas, etiquetas y avances de `Cobblemon-fabric-1.8.4+1.21.1.jar` sin `PUMPKIN_AOT_SKIP_DATA` (todavía con `PUMPKIN_AOT_SKIP_MIXINS=1`):

- **Lectura y validación de datos Fabric 1.21 (`worldgen`):**
  - Condiciones de carga `fabric:load_conditions` (`fabric:all_mods_loaded`, `fabric:any_mod_loaded`, `fabric:not`, `fabric:and`, `fabric:or`, `fabric:true`, `fabric:false`) evaluadas con prioridad sobre `neoforge:conditions` en mods Fabric y eliminadas antes de leer cada JSON.
  - Envolturas de código para modificadores de colocación (`pumpkin:code_placement`), predicados (`pumpkin:code_predicate`), procesadores jigsaw (`pumpkin:code_processor`) y disparadores de avances (`pumpkin:code_trigger`), además de `minecraft:random_offset` (`Placement::RandomOffset`) y `minecraft:random_patch` (`FeatureDefinition::RandomPatch`).
  - Carpetas y formatos de 1.21/Cobblemon: `worldgen/configured_feature/` activado para mods 1.21 (con aplanado de `"config"` y alias `Name`/`Properties` en `MaterialBlock` y `*_state_provider`/`*_provider` en `StateProvider`), archivos directos en `data/<namespace>/` ignorados como fuera de registros, `painting_variant/`, `tags/{memory_module_type,activity,painting_variant,point_of_interest_type}/`, contextos de botín `fishing` y del mod, y disparadores de avance `placed_block`, `player_interacted_with_entity`, `any_block_use` y `started_riding`.
- **Instalación en el host (`cooking-pot-world`):**
  - Registro dinámico de las entidades del mod (`Registry.register(BuiltInRegistries.ENTITY_TYPE, …)`) en `EntityType` antes de resolver etiquetas de entidades.
  - Alias de bloques de 1.21 (`minecraft:chain` → `minecraft:iron_chain`), inferencia de `pattern` en `smithing_trim` desde `trim_pattern.template_item`, omisión controlada de recetas (`196`) y tablas de botín específicas del mod, y respaldo parcial (`read_item_stack_partial`) en iconos de avance con componentes propios (`cobblemon:pokemon_item`, etc.).
  - `ProcessorLists.*`, `RegistryAccess$Frozen.registryOrThrow` y `Registry.getHolder`/`getHolderOrThrow` en `worldgen/processor_list` y `worldgen/template_pool`, permitiendo que `ServerStarting` (`CobblemonStructures.registerJigsaws`) complete sin rechazos.
- **Comprobado tras los cambios:**
  - `test-compat.sh`: 167/167, 43/43 y 5/5 pruebas unitarias en verde (0 fallos).
  - `check-content-aot` sobre `Cobblemon-fabric-1.8.4+1.21.1.jar` sin `PUMPKIN_AOT_SKIP_DATA`: código de salida `0`.
  - Arranque de Cobblemon sin `PUMPKIN_AOT_SKIP_DATA` (`--features wide-block-state-ids`, `PUMPKIN_AOT_SKIP_MIXINS=1`): `FABRIC_EXPERIMENT_READY`, `exit=0`, 0 rechazos en `ServerStarting` (`4` etiquetas de tipos de entidad, `202` de bloques, `245` de ítems, `593` recetas cargadas + `196` de mod omitidas, `103` `placed_feature`, `192` etiquetas de biomas, `67` estructuras jigsaw, `25` etiquetas de estructuras, `10` conjuntos de estructuras y `811` avances).
  - Regresiones 26.3 (`regress-263.sh` con `--features wide-block-state-ids`): First Join Message `24/24` iguales, Alternate Current `140/140` iguales (frío y caliente), XP Tome `15/15` iguales (frío y caliente), `exit 0`.

Pendiente (etapa 2):

- **Recarga de datos propios de mods (`SERVER_DATA`, etapa 2C).** Conectar `ResourceManagerHelper.get(PackType.SERVER_DATA).registerReloadListener` para cargar especies, movimientos, habilidades, evoluciones y apariciones de Cobblemon.
- **Mixins del servidor (sin `PUMPKIN_AOT_SKIP_MIXINS`, etapa 2D).** Auditar y servir los mixins de Cobblemon y los `createBlockStateDefinition` pendientes (`WistensuFlowerHeadBlock`, `WistensuFlowerVineBlock`).
- **Conexión de clientes 1.21.1 con mods y combates (etapa 2E).** Codificación/decodificación de paquetes (`StreamCodec` + `ByteBuf`), aparición de Pokémon, comandos en vivo y combates con Showdown.
- **Reflexión de Kotlin y Villager Names.** `KClasses.getMemberProperties` sigue devolviendo una lista vacía (shortcut) en la validación de configuración. El fallo de Villager Names no era del mod: su prueba llenaba un chunk sin cargar.

## Cobblemon 1.8.4 en juego (24-12-2026)

Con los mixins y los datos del mod activados, y un cliente de prueba 1.21.1 que habla el protocolo completo:

| Parte | Comprobado |
|---|---|
| Registros y datos | El cliente recibe los registros del mod en su orden y todos sus datos (especies, movimientos, tablas) |
| Pokémon | Aparecen solos, se mueven, se guardan y se dan por comando |
| Captura y combate | Poké Ball y combate salvaje hasta el final: ganar, perder, cambiar de Pokémon (por turno o tras debilitarse), rendirse y huir alejándose. Entre dos jugadores, retar, aceptar, ganar y rendirse. Contra un entrenador (`/spawnnpc`), hablarle, retarlo desde su diálogo y un combate doble con su IA y los objetos de su equipo. Showdown corre en QuickJS |
| Reglas de juego | Las del mod y las de 1.21.1 por su nombre en `/gamerule`: consultar y cambiar. Las del mod se guardan con el mundo |
| Mundo | Rasgos por código y edificios de aldea. Los biomas, sus rasgos y sus apariciones son los de 1.21.1, y no se generan los bloques ni los objetos posteriores |
| Menús | Olla de campamento, máquina de MT y cofre dorado: abrir, mover objetos, procesar y recoger; la de MT enseña el movimiento y gasta la MT. Pasto: dejar un Pokémon del PC suelto y recogerlo. Máquina de fósiles: montarla, llenarla, revivir a Kabuto y recogerlo con una Poké Ball (el reloj de 12 minutos, adelantado con `/data modify`) |
| Pesca | Nueve lances con la Poké Caña: los nueve sacan un Pokémon salvaje y su experiencia. El cebo se pone con clic derecho sobre la caña en el inventario (sin comprobar que se gaste al pescar) |
| Montar | Un Arcanine de nivel 50: subir, conducirlo y bajar a su lado. La barca de bonguri: colocarla, subir, remar y bajar agachándose |
| Trato con Pokémon | Miltank y Mooshtank: leche, sopa y estofado sospechoso con el efecto de la flor. Wooloo: esquilar y teñir. Eevee: la piedra trueno se gasta. Squirtle: un caramelo raro lo sube de nivel 20 a 21. El zumo de bonguri quita hambre |
| Té y efectos | La olla prepara un té siniestro con azúcar y hierba mental; al beberlo da velocidad y `cobblemon:mental_restoration`, que el cliente recibe y pierde a su hora. `cobblemon:cleanse_negative` quita el veneno y deja la velocidad |
| Estadísticas y logros | Capturas, entradas de la Pokédex y objetos usados llegan al cliente con su número. MoLang ve un logro concedido (`q.player.has_advancement`) |
| Bloques en el mundo | El compostador acepta los cultivos del mod y su madera arde. Un dispensador echa miel o agua a las hojas de sacarino |
| Hombro | Un Pikachu sube al hombro y los clientes reciben sus datos; al morir el jugador vuelve al equipo y puede salir otra vez |
| Relevo | Contra un entrenador, tras caer los dos Pokémon en combate salen los siguientes |
| Recetas | Mesa de trabajo, olla, soporte para pociones y mesa de herrería |
| Recetas en el cliente | Las 2 117 recetas del servidor, leídas hasta el último byte |
| Libro de recetas | Las recetas se desbloquean al recoger ingredientes o con `/recipe`. Un clic coloca los ingredientes de una, otro suma, con mayúsculas coloca el máximo, y si faltan enseña la receta en gris. Comprobado en el inventario (tablas de roble) y en la olla (antídoto y estofado), también tras `/reload` |
| Persistencia | Tras cerrar y volver a abrir: equipo, PC, contenido de cofres y olla, y Pokémon del mundo |

Cómo encaja cada pieza:

- **Clases compañeras.** Las clases de Minecraft que el código del mod necesita con comportamiento (`RecipeManager`, `Menus`, `Containers`, `LootTable`…) están escritas en Java en `src/aot/jdk/pumpkin/codecs`. El compilador las pone en lugar de las de Minecraft del mismo nombre.
- **Tipos de receta del mod.** El host pasa cada receta al `RecipeManager` compañero, que la lee con el serializador del mod. Las que son de Minecraft las sigue llevando el motor.
- **Soporte para pociones.** El motor ofrece dos ganchos (`mod-brewing.patch`): qué admite cada hueco y qué sale. Los atienden los mixins del mod.
- **Recetas para clientes anteriores a 1.21.2.** Esos clientes reciben la lista entera (`UPDATE_RECIPES`); el motor solo escribe el paquete posterior. `server_mixins/recipe_sync.rs` la compone con las de Minecraft, las de los paquetes de datos y las de los mods, sin las que usan objetos que el cliente no tiene.
- **Libro de recetas.** El motor lleva las recetas desbloqueadas; `mod-recipe-book.patch` le añade las de los mods y avisa de cada cambio. `server_mixins/recipe_book.rs` escribe los paquetes de 1.21.1 y los menús del mod colocan con su propio `RecipeBookMenu`.
- **Botín.** Una instancia 1.21.1 usa las tablas de cofres, arqueología, pesca y vasijas de su JAR; las de bloques y criaturas siguen siendo las de 26.3. `server_mixins/loot.rs` pasa cada tabla como JSON por `LootTableEvents.MODIFY`, y Cobblemon añade sus grupos a 22. `mod-loot.patch` deja que el motor pregunte al mod por sus propias condiciones de entidad (`cobblemon:poke_bobber`) y que las vagonetas usen también las tablas de los mods.
- **Formas y ticks aleatorios de los bloques.** Al terminar los mods, `server_mixins/blocks.rs::settle` pregunta a la clase de cada bloque la forma de cada estado (`getShape`, `getCollisionShape`) y si recibe ticks aleatorios (`isRandomlyTicking`). Donde la clase no lo dice valen sus propiedades (`noCollission`, `randomTicks`) o el bloque de Minecraft de la misma clase. `mod-block-shapes.patch` deja que el registro del motor lleve una forma por estado; antes todo bloque de mod era un cubo sólido y ninguno crecía.
- **Cultivos y retoños.** `BushBlock`, `CropBlock`, `SaplingBlock` y `TreeGrower` de 1.21.1 se compilan con el mod, así que crecen, sobreviven y aceptan polvo de hueso con las reglas de su versión. El árbol lo coloca la `Feature` del propio mod sobre el mundo vivo (`features.rs::configured`). Un retoño de mod que haga crecer un árbol de Minecraft se rechaza: ningún mod del corpus lo hace.
- **Mundo de 1.21.1.** El arrancador pasa al host los biomas del JAR oficial de la versión. `version-content.patch` permite que sustituyan a los del motor y que los estados de bloque posteriores no se coloquen; una pila de un objeto que la versión no tiene queda vacía.
- **Componentes de objetos.** El traductor escribe comida, pociones, encantamientos, atributos, herramientas, adornos, discos y perfiles con los campos que leen los clientes anteriores a 1.21.5. Con los de 26.3, el cliente se desconecta.

- **Efectos.** Las clases `net/minecraft/world/effect/` se compilan con el mod. `mod-effects.patch` deja que el motor lleve efectos ajenos y avise en cada tick; `server_mixins/effects.rs` los une con los del jugador.
- **Estadísticas.** El motor las guarda por número. Las de los mods llevan uno sacado de su nombre, estable entre arranques, y el traductor pone el del registro del cliente.
- **Compostador y fuego.** Los mods los declaran antes de que el motor tenga sus bloques y objetos, así que `settle_chances` los aplica al terminar el registro (`mod-compostables.patch`).
- **Dispensadores.** `mod-dispensers.patch` pregunta primero al comportamiento registrado por el mod. `DispenseItemBehavior` se compila con él, para que los comportamientos encadenados se llamen entre sí.

### Lo que vuelve del disco

La prueba guarda seis Pokémon en el equipo, uno en el PC, un cofre dorado y una olla con objetos y un cofre de Minecraft; cierra, abre el mismo mundo y los lee otra vez. Especie, nivel, brillo, PS, naturaleza y habilidad coinciden, y los tres contenedores conservan lo suyo. Lo que hizo falta:

- **Cargar antes de tener nivel.** Una entidad de bloque lee su NBT antes de `setLevel`, como en Minecraft. Con nivel, avisaba al mundo, que la volvía a crear sin fin.
- **Marcar el chunk.** `blockEntityChanged` y `setUnsaved` lo marcan para el siguiente guardado.
- **Datos completos al motor.** El motor guarda como contenido del bloque lo que se manda al cliente, así que recibe todo lo que el bloque guarda y no solo su `getUpdateTag`.
- **El chunk del jugador que se va.** El motor lo descargaba sin copiar sus contenedores (`block-entities-of-leaving-player.patch`).
- **`NonNullList.clear`.** Una lista de tamaño fijo vuelve a su valor inicial en vez de quedarse sin huecos.
- **`getConstructor` sin constructor.** Lanza `NoSuchMethodException`, que es como el mod decide cómo crear cada almacén.
- **Lo que no se puede leer se conserva.** Una entidad que el mod no consigue cargar se guarda tal como estaba y se avisa en el registro.

### Lo que Cobblemon pregunta al mundo

- **Estructuras.** `StructureManager` responde qué estructuras llegan a un chunk (`mod-structure-queries.patch`). En una aldea aparecen 24 especies más.
- **Puntos de interés.** `PoiManager` busca los bloques en los chunks. Un mod da los estados de sus puntos antes de registrar sus bloques; `state_id` los resuelve cuando ya tienen número. El hábitat con `ReplaceSpawns` deja solo las especies de su grupo, y al quitarlo vuelven las 58 de antes.
- **Colmenas.** Un Combee entra y sale de una colmena o un nido junto a las abejas (`mod-hive-occupants.patch`, `server_mixins/hives.rs`).
- **Carteles y explosiones.** Un objeto de mod puede hacer brillar un cartel. El motor pregunta al bloque antes de romperlo con una explosión (`survives_explosion`): solo se rompe si el `onExplosionHit` del mod llama al de Minecraft. Así el corral suelta a sus Pokémon (`mod-engine-access.patch`).
- **Lambdas en mixins.** Al tejer un mixin, sus entradas de `BootstrapMethods` se añaden a las de la clase objetivo y sus `invokedynamic` se renumeran. Antes llamaban a las lambdas de la clase objetivo que tenían el mismo número.

Límites: la búsqueda de puntos no sabe cuáles están ocupados ni lee las etiquetas de los mods; una estructura llega sin sus piezas; de los cambios de un mod en un cartel solo cuenta el brillo.

Límites conocidos:

- La comida de 1.21.1 llega siempre con 1,6 s, sin efectos ni recipiente. `can_break` y `can_place_on` no llegan al cliente.
- `/gamerule` admite también los nombres de 26.3 en una instancia de 1.21.1. `spawnChunkRadius` no existe, porque Pumpkin no tiene chunks de aparición.
- Libro de recetas: si está abierto y su filtro se olvidan al reiniciar el servidor.
- Mundo de 1.21.1: los mapas de explorador siguen siendo los objetos de 26.3 y faltan las algas de las cuevas.
- El evento de botín solo existe para la API v2 de Fabric y cuando las tablas de la versión llegan como JSON (instancias 1.21.1).
- Un bloque de mod cuya forma depende de sus vecinos o de su entidad de bloque (`dynamicShape`) usa en el servidor la forma que da sin nivel.
- Hombro: no se guarda al cerrar el servidor; el Pokémon vuelve al equipo en el siguiente arranque (según el código del mod, sin probar).
- Efectos de mods: `/effect` no los conoce, y no aplican modificadores de atributos ni sonidos propios. Los del hombro no se han probado, porque ninguna especie los trae.
- Dispensador: la botella vacía cae al lado en vez de volver a su inventario.
- Pesca: sin el logro por objeto pescado y con el azar del flotador sin semilla. Montar: sin probar con dos jinetes, la barca con cofre ni al salir del servidor montado.

### El fallo intermitente de los rasgos

En algunos arranques, un rasgo (`cobblemon:apricorn_tree`, `cobblemon:type_gem`) dejaba de generarse porque su configuración guardada apuntaba a memoria ya liberada. `in_permanent()` leía la cuenta de `<clinit>` en curso sin tener el módulo: si otro hilo inicializaba una clase, este se daba por permanente y guardaba un objeto de una sola llamada. Ahora solo cuenta la inicialización del propio hilo.

### La memoria del módulo

Con un jugador moviéndose, la memoria del módulo (4 GiB) se llenaba a los 6 minutos y Cobblemon dejaba de responder (estado 3). Ahora:

- Los huecos que deja una llamada se reutilizan para objetos de cualquier tamaño.
- El host guarda solo el objeto que necesita y lo que este alcanza (`retain_word`), no todo lo creado en la llamada. Cada recargador de datos corre en su propia llamada.
- A partir de 512 MiB nuevos, y luego cada 256, una recogida completa busca qué se alcanza todavía desde la memoria del proceso y libera el resto. Detiene el módulo mientras corre. Si un objeto vivo lleva a memoria sin clase, avisa con `COLLECT:` y no libera nada; los nodos y tablas que una colección ya soltó no cuentan.

Prueba de 20 minutos (host `perf`, un jugador, nueve teletransportes): ningún fallo, 2,9 de los 4 GiB usados y tres recogidas de 0,6 a 1,1 s. El proceso acaba en 4,4 GB y aún crece despacio.

Las consultas que un mod repite millones de veces (bloque, fluido, etiqueta, bioma) se responden en `hot`, antes de las etapas de `serve_slot`, y las constantes poco comunes se buscan entre las de su clase. En esa prueba, el módulo pasó de estar ocupado 1764 s a 929 s con más llamadas, las colocaciones de gemas de más de medio segundo bajaron de 200 a 41, y los avisos de retraso, de 35 a 7. `PUMPKIN_AOT_PROFILE` muestra al cerrar las llamadas al host que más tiempo suman (`SLOT`).

Límite: la recogida completa solo existe en Linux x86_64.

### Los mods de 26.3, repasados

Con el código de Cobblemon dentro, los mods de 26.3 dan lo mismo que sus servidores reales: Alternate Current 140/140 en frío y en caliente, First Join Message 24/24, XP Tome 15/15, FallingTree 6/6, Starter Kit 5/5, Villager Names 8/8 y Flat Savanna con sus alturas de siempre (6356/6400).

El repaso encontró cuatro regresiones, ya corregidas:

- **`Registry.get(id)`.** Hasta 1.21.1 devuelve el objeto; desde 1.21.2, su `Holder` en un `Optional`. Las dos llamadas llegan al host con la misma firma, así que decide la versión de la instancia.
- **`getChunkSource()`.** El nivel responde por sus chunks, y `blockChanged` ya lo acepta.
- **Paquetes integrados.** Registrar uno con `ResourceManagerHelper` no abre ningún recurso, así que no cambia los flujos de `java.io` del mod.
- **Textos de los mods.** Se dan al motor con `add_translation`, y la consola los muestra en inglés en lugar de su clave.

Pumpkin no mantiene cargados los vecinos de un chunk forzado, como sí hace el servidor de Minecraft.

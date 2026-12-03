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
| Comandos | 11 comandos solo en 26.3 (`dialog`, `waypoint`, `rotate`, `test`, `version`…). |
| Paquetes | 5 grupos distintos; los traduce el traductor de protocolo. |
| Datos | 17 tipos de datos comunes cambian de formato. Por ejemplo, en las recetas 1.21.1 escribe los ingredientes como `{"item": …}` o `{"tag": …}` y 26.3 como texto. Las tablas de botín, los avances (predicados), los encantamientos, los biomas, las estructuras y el ruido también cambian. Además, 26.3 tiene tipos de datos que 1.21.1 no tiene. |
| API de Minecraft | 6 148 clases en 1.21.1 y 7 762 en 26.3. 4 944 son comunes; de ellas, 2 158 cambian algún miembro. Hay 419 clases que solo cambiaron de paquete, como `net/minecraft/Util` → `net/minecraft/util/Util`. Las clases renombradas, como `ResourceLocation` → `Identifier`, se tratan en el perfil de API. De lo que usa el código de Cobblemon, el 87 % de las clases y de los métodos es igual en las dos versiones. |

## Etapas del perfil 1.21.1

1. Catálogo de diferencias: hecho, `tools/version_diff.py`.
2. Instancia 1.21.1 sin mods: contenido, datos y generación de mundo de 1.21.1, comparada con un servidor 1.21.1 real.
3. API 1.21.1 para los mods: el host sirve los nombres de 1.21.1 a partir de las tablas generadas. En marcha, ver abajo.
4. Ganchos de mixins y modelo de entidades que piden los mods (Cobblemon).
5. Sincronización de registros de Fabric con clientes 1.21.1 con mods.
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

La inicialización de Cobblemon llega ahora a `BestSpawnerConfig.<clinit>`. Ahí falla `GsonBuilder.registerTypeAdapter(SpawnablePositionType.class, …)`: el modelo de Gson es el de las configuraciones, y una clase no es todavía un `java.lang.reflect.Type`. Cobblemon hace 948 llamadas a Gson: árboles `JsonElement`, adaptadores propios y la deserialización reflexiva de sus clases de datos. La siguiente etapa es Gson real (el 2.10.1 que trae el servidor 1.21.1) sobre reflexión compilada.

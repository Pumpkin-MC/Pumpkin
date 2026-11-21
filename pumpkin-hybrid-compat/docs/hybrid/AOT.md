# Investigación AOT y primera prueba propuesta

## Alternativas investigadas

| Tecnología | Qué aporta al diseño | Límite para Pumpkin Hybrid |
| --- | --- | --- |
| GraalVM Native Image | Traduce Java a ejecutables y bibliotecas nativas. Ofrece análisis de alcance, metadatos para reflexión y modelos de inicialización. | Su hipótesis de mundo cerrado y los requisitos de configuración no resuelven por sí solos la carga de JAR arbitrarios, las transformaciones de loaders ni el enlace con las APIs de Pumpkin. Es una referencia para semántica, análisis y rendimiento. [Native Image](https://www.graalvm.org/latest/reference-manual/native-image/) · [Metadatos de alcance](https://www.graalvm.org/latest/reference-manual/native-image/metadata/) |
| OpenJDK Leyden y Eclipse OpenJ9 | Enseñan estrategias de preparación y caché. Leyden prepara carga y enlace de clases. OpenJ9 reutiliza métodos compilados AOT desde su caché compartida. | Ambos ejecutan mediante su JVM. Una caché del runtime Java no define el ABI ni los módulos cargables por el host Rust. [JEP 483](https://openjdk.org/jeps/483) · [OpenJ9 AOT](https://eclipse.dev/openj9/docs/aot/) |
| TeaVM | Muestra cómo traducir bytecode a otros runtimes y modelar bibliotecas Java para un destino concreto. | Sus destinos documentados y las restricciones de reflexión y bibliotecas no bastan para los módulos nativos y APIs de Minecraft que requiere el servidor. [TeaVM](https://teavm.org/docs/intro/overview.html) |
| Cranelift | Backend escrito en Rust que permite bajar una IR a código máquina. Es adecuado para probar emisión de objetos embebida. | El frontend Java, el runtime, la verificación, las transformaciones y los contratos con Minecraft siguen siendo trabajo del proyecto. LLVM se puede evaluar con la misma IR si aparecen necesidades concretas de destino u optimización. [Cranelift](https://cranelift.dev/) |

Para la primera prueba se propone Cranelift por su integración directa con el crate Rust. El resultado esperado es código máquina generado, con tipos, excepciones y operaciones Java definidos en el frontend y su runtime.

## JAR y camino de ejecución observado

El artefacto es Teleport Commands 1.3.5 para Minecraft 26.3. SHA-256 `bc4d0b93a27fd8e9ef54b5960e4d0ee5df0c2c9c3fe95d84abb8dedc111b7773`. El JAR declara Java 25, Fabric Loader >=0.19.5, una entrada principal y Mixins de arranque, comandos y muerte del jugador. Inspeccioné metadatos y bytecode del JAR publicado con `unzip` y `javap -c -p`. [Artefacto original](https://modrinth.com/mod/teleport-commands/version/EDcoFIQF)

| Ruta | Dependencias observadas |
| --- | --- |
| Entrada y arranque | Fabric `ModInitializer`, Mixins de `MinecraftServer.runServer` y constructor de `Commands`. El arranque obtiene la ruta del mundo y usa `Path`, E/S y Gson para datos del mod. |
| Registro y contexto | Brigadier registra y ejecuta ramas de comandos. `ServerPlayer`, UUID, `ServerLevel`, identificadores de dimensión y componentes de chat describen al jugador, el mundo y el resultado. |
| Acción de juego | `/sethome` registra la posición a nivel de bloque. `/home` resuelve dimensión y llama a `ServerPlayer.teleportTo`. También aparecen sonido, partículas, habilidades y un temporizador Java. |
| Método inicial | `dev/mrsnowy/teleport_commands/utils/tools.roundedBlockPos(Lnet/minecraft/world/phys/Vec3;)Lnet/minecraft/core/BlockPos;`. Usa tres getters, `Math.floor`, `Math.round`, conversiones numéricas y el constructor de `BlockPos`. |

El método inicial contiene `new`, `dup`, `aload_0`, `invokevirtual`, `invokestatic`, `d2i`, `l2i`, `invokespecial` y `areturn`. En X y Z aplica piso y convierte de `double` a `int` con saturación. En Y redondea a `long` con empates hacia positivo y conserva los 32 bits bajos. El comportamiento de `Math.round` incluye NaN y saturación a `long`. Debe conservarse también cerca de los límites de redondeo de `double`. [JVMS §6](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-6.html) · [Java 25 Math](https://docs.oracle.com/en/java/javase/25/docs/api/java.base/java/lang/Math.html)

## IR inicial propuesta

Cada función incluye clase, método, descriptor y offsets de bytecode. El frontend mantiene una pila de valores tipados y locales al construir bloques básicos. Verifica tipos, valores sin inicializar, llamadas y retornos. Los tipos iniciales son `i32`, `i64`, `f64` y `ref<Class>`. Las operaciones distinguen conversiones Java, llamadas resueltas, reserva e inicialización de objetos y retornos. Las llamadas que puedan fallar tienen aristas explícitas hacia una excepción o un error del host. Una instrucción, clase o enlace fuera del perfil detiene la compilación del método y produce un diagnóstico con offset.

```text
roundedBlockPos(v: ref<Vec3>) -> ref<BlockPos> | exception
entry:
  p0 = new_uninit BlockPos
  x1 = call Vec3.x(v)
  x2 = java_d2i(java_floor(x1))
  y1 = call Vec3.y(v)
  y2 = java_l2i(java_round_f64_to_i64(y1))
  z1 = call Vec3.z(v)
  z2 = java_d2i(java_floor(z1))
  p1 = init BlockPos(p0, x2, y2, z2)
  return p1
```

`call Vec3.x` propaga la excepción de referencia nula. Verificar `new`, el uso de la copia sin inicializar y la llamada al constructor antes de bajar la función. La primera prueba permite ejecutar las llamadas resueltas a `Math` como primitivas Java del runtime y adaptar `Vec3` y `BlockPos` a valores gestionados por handles del host. Las conversiones con semántica demostrada pueden bajarse directamente a Cranelift. Esta selección evita exigir un GC completo para un caso de alcance acotado.

El ABI inicial usa argumentos y resultados con representación C y versión explícita. Los módulos reciben una tabla de importaciones y devuelven un estado y un valor. Los handles incluyen tipo, vida útil y ámbito. Se validan también las capacidades que requiere el módulo. Las llamadas a Minecraft se enlazarán a adaptadores de Pumpkin comprobados por versión. El formato de caché incluirá hash del módulo, identidad del compilador, ABI, CPU y entradas completas de análisis y transformación. [Diseño del runtime y caché](ARCHITECTURE.md)

## Referencia diferencial ejecutada

Ejecuté el método del JAR original con Temurin 25.0.5+8 y las clases vanilla de Minecraft 26.3. La salida fue:

| Entrada X, Y, Z | Resultado |
| --- | --- |
| `12.5, 49, 12.5` | `12, 49, 12` |
| `-0.01, -2.5, 44.999` | `-1, -2, 44` |
| `-0.0, 2.5, 0.0` | `0, 3, 0` |
| `1.9, 2147483648.0, -1.01` | `1, -2147483648, -2` |
| `NaN, NaN, NaN` | `0, 0, 0` |
| `+∞, +∞, -∞` | `2147483647, -1, -2147483648` |
| `-∞, -∞, +∞` | `-2147483648, 0, 2147483647` |
| Referencia nula | `NullPointerException` |

## Prueba Cranelift

1. Leer `.class` directamente del JAR fijado y seleccionar el método por descriptor. Registrar clase, offsets, hash del bytecode y el conjunto de importaciones. Los valores de prueba se extraen del oráculo Java. La traducción debe funcionar con una variante del método que cambie una constante o una operación reconocida y produzca el resultado correspondiente.
2. Bajar la IR mediante Cranelift, emitir un objeto y enlazarlo como módulo nativo. Exportar una entrada con versión, un manifiesto de importaciones y la función. Ejecutarla desde un binario Rust de prueba en un entorno sin `java` ni `libjvm`. Confirmar por símbolos o mapas de proceso que se cargó el módulo emitido.
3. Comparar valores y excepciones con la tabla anterior, valores vecinos a `±0.5` y enteros de 32 y 64 bits, y un conjunto reproducible de entradas aleatorias. Incluir un método fuera de perfil y bytecode inválido. Ambos deben fallar con causa y ubicación antes de publicar el módulo.
4. Repetir con caché fría y caliente y registrar tiempo, CPU, RSS, tamaño de artefacto y número de compilaciones. Cambiar JAR, ABI y opciones en ensayos separados. Verificar que una entrada dañada o incompleta se descarta y que el módulo anterior continúa disponible hasta publicar un reemplazo válido.
5. Tras la prueba del método, ampliar a un efecto del mod que use un servicio real de Pumpkin y a un plugin Java que coexista con él. La cobertura de un método es un hito del compilador. La compatibilidad del servidor se acepta con los criterios de juego del [roadmap](ROADMAP.md).

### Resultado del prototipo

El comando `aot-pilot` en Linux extrae la clase del JAR, verifica la pila del método y emite un objeto con Cranelift 0.137.1. Usa `cc -shared` para producir el ELF, valida su integridad y llama al símbolo `pumpkin_aot_block_pos` desde Rust. El símbolo `pumpkin_aot_abi` identifica el contrato del módulo. El perfil verificado usa Linux x86‑64 y Java 25 solo para generar la referencia diferencial.

```bash
cargo run --locked -- aot-pilot /ruta/teleport_commands-merged-26.3-v1.3.5.jar .local/aot -0.01 -2.5 44.999
cargo run --locked -- aot-pilot /ruta/teleport_commands-merged-26.3-v1.3.5.jar .local/aot --null
PUMPKIN_AOT_TEST_JAR=/ruta/teleport_commands-merged-26.3-v1.3.5.jar \
  cargo test --locked -- --include-ignored
```

- El método generado dio los mismos valores y la misma excepción nula que los ocho casos de la tabla. Coincidió también con 548 pruebas frente al JAR original en Temurin, con 512 ternas de bits IEEE 754 aleatorias con semilla Python `2603` y 36 casos vecinos a empates y límites numéricos.
- Cambiar el primer acceso de `Vec3.x()` a `Vec3.z()` en el bytecode cambió el resultado de `-1,-2,44` a `44,-2,44` y generó otro módulo. Una conversión con pila inválida se rechazó con el offset `@3` sin publicar un binario. Alterar el ELF en caché forzó una reconstrucción y conservó la entrada válida del JAR alternativo.
- La compilación y la ejecución se realizaron con un entorno sin Java en `PATH`. `LD_DEBUG=files` confirmó la carga de `module.so`. `readelf` confirmó los dos símbolos exportados y la ausencia de dependencias dinámicas de Java en ese ELF. El módulo ocupa 15 000 bytes en ese equipo.
- Una tanda exploratoria del CLI de desarrollo registró 38,05 ms para el proceso con caché fría y una mediana de 10,08 ms con caché caliente. Incluye lanzamiento, SHA-256, lectura del JAR y carga del módulo. La muestra se tomó durante trabajo concurrente en la máquina y no sirve para comparar rendimiento de servidores.

El ABI del piloto usa un indicador de referencia presente, las tres componentes del valor y un área de salida de tres enteros. `BlockPos` se verifica como objeto sin inicializar en la pila y se materializa como esos enteros. Se verifica que el inicializador estático del JAR se limita a un conjunto privado de cadenas que el método seleccionado no usa. Quedan pendientes la inicialización Java general y los objetos gestionados. La caché usa directorios locales de confianza y comprueba hash y versión antes de cargar. El módulo sigue siendo código máquina con los permisos del proceso.

La clave de la caché cubre el SHA-256 del JAR completo, el compilador, el ABI y la configuración de CPU. Tras verificar el manifiesto y el ELF bajo el bloqueo de esa clave, el arranque omite las clases que solo necesita el compilador. Farmer’s Delight y Tech Reborn siguen leyendo los datos de clase que usa el host durante el juego. Se comprueba si el archivo del JAR cambió durante su lectura para evitar publicar un módulo con una clave anterior. [Medición del arranque](PERFORMANCE.md#reutilización-de-módulos-en-el-arranque-del-perfil-completo)

El lanzador comparte el cálculo SHA-256 del compilador. `check-content-aot` y el arranque con la caché completa funcionan con `PATH` vacío. En esa recarga, el cliente Fabric recuperó la olla y el hogar, CommandBlocker aplicó los permisos y Pumpkin reutilizó los once ELF sin JVM. La descarga inicial usa `curl` y la compilación o reparación de un ELF usa `cc`.

### Integración con el servidor Pumpkin

El crate `pumpkin-hybrid-host` inicia `PumpkinServer` y registra un adaptador con `PluginLoader` y `Context::register_command`. La preparación y el enlace se completan antes de arrancar el motor. El comando entrega la posición del contexto de Pumpkin al ELF y publica el resultado en el chat o la consola. El adaptador mantiene la biblioteca en memoria mientras el comando puede ejecutarse. Una prueba elimina las copias del JAR y la caché tras preparar el módulo y comprueba que las llamadas siguen funcionando.

- En dos arranques de la misma instancia, la consola devolvió `AOT BlockPos -1 50 44` para `execute positioned -0.01 49.5 44.999 run aotblockpos`. La primera ejecución enlazó el ELF con un `PATH` que contenía solo las herramientas de enlace. La segunda reutilizó el mismo archivo con un `PATH` vacío de ejecutables y conservó su fecha de modificación. Los mapas de ambos procesos mostraron `module.so` y ausencia de `libjvm`.
- Un cliente Minecraft 26.3 entró en esa instancia Pumpkin tras el reinicio. El chat recibió `AOT BlockPos -1 121 44` al ejecutar `/execute positioned -0.01 120.5 44.999 run aotblockpos`. Pumpkin guardó el mundo y salió normalmente con `stop`.

### Referencia para el primer plugin Bukkit

HNoJoinMessage 1.0.0 es un plugin Bukkit de una clase, compilada para Java 8. Su JAR anuncia `api-version: '1.13'` y su único punto de entrada es `com.hnojoinmessage.HNoJoinMessage`. El JAR de la prueba tiene SHA-256 `4dc6f5b7be8b026304fa70bb6a3f7684b8adb430d4327f3fa0c6cc7dd7314363`. [JAR original](https://cdn.modrinth.com/data/epuCx51k/versions/TUxQOobU/HNoJoinMessage-1.0.0.jar)

La prueba de referencia ejecutó Paper 26.3 build 205 en Temurin 25.0.5. Se conectó y desconectó el mismo cliente Minecraft 26.3 en dos arranques del mismo mundo local. `list` confirmó al jugador en ambos. Con el plugin activo desaparecieron los anuncios de entrada y salida. El chat del cliente y la consola volvieron a mostrar la entrada en el control, y la consola registró también el anuncio de salida. [Paper 26.3 build 205](https://fill-data.papermc.io/v1/objects/a0a58f532f08054ea92eb916d3edb6ed3c86429d77175317304f6e995cce9968/paper-26.3-205.jar)

| Contrato observado con `javap` | Criterio para el piloto nativo |
| --- | --- |
| El constructor delega en `JavaPlugin.<init>()`. | Verificar la clase e inicializar su instancia dentro del ciclo de vida de Pumpkin. |
| `onEnable` llama a `PluginManager.registerEvents(this, this)`. Los dos métodos llevan `@EventHandler(priority = HIGHEST)`. | Resolver el punto de entrada desde `plugin.yml`, validar la API y registrar los callbacks en las posiciones de ejecución equivalentes para el perfil. |
| En entrada y salida, el bytecode llama al setter del mensaje con `null`. | El ELF decide el efecto. El host aplica la supresión del anuncio y deja intacta la conexión y el mundo. |
| `onDisable` llama a `HandlerList.unregisterAll(this)`. | Al desactivar el plugin, Pumpkin retira sus registros y los anuncios vuelven a aparecer. |

### Traducción del plugin y ejecución en Pumpkin

La primera prueba fijó el descriptor `plugin.yml` y verificó los métodos de ciclo de vida, las firmas y las anotaciones de HNoJoinMessage. Los dos cuerpos de evento se traducen a funciones ELF que retornan el efecto de suprimir o conservar el anuncio. La inicialización y el registro de callbacks comprobados se resuelven contra el ciclo de vida de Pumpkin. El gestor de plugins de Pumpkin retira los callbacks al descargar el plugin. La integración cubre un callback que modifica cada evento. El orden entre varios listeners Bukkit queda pendiente.

La prueba del compilador modifica el bytecode de `onJoin` para eliminar el setter. El nuevo ELF conserva el anuncio de entrada y sigue suprimiendo el de salida. También verifica el rechazo de un opcode incompatible en `onJoin@0` y de un descriptor alternativo `paper-plugin.yml`. La caché incluye tanto el hash del JAR como el de los bytes exactos entregados al traductor. Al arrancar con ambos JAR, un error de traducción se devuelve antes de iniciar el servidor.

En Pumpkin 26.3, ambos JAR originales generaron dos ELF en el primer arranque. El segundo arranque reutilizó ambos con `PATH` vacío de ejecutables. En ambos, los mapas del proceso mostraron los dos módulos y ausencia de `libjvm`. Un cliente Minecraft 26.3 entró en ese mundo, recibió `AOT BlockPos -1 121 44` desde el método de Teleport Commands y se desconectó. La consola confirmó uno y después cero jugadores con `list`, y el cliente y el servidor omitieron el anuncio de entrada. Tras `plugin unload HNoJoinMessage`, el mismo cliente volvió a entrar y salir. La consola volvió a emitir ambos anuncios y el cliente volvió a mostrar la entrada.

### Descubrimiento de plugins Bukkit por descriptor

El compilador obtiene la clase principal de `plugin.yml`, verifica que coincide con la clase del JAR y busca los callbacks por descriptor del evento y anotación `@EventHandler`. El nombre del plugin y su versión se usan en el gestor de Pumpkin. El perfil admite una clase sin estado que herede de `JavaPlugin`, registre su propio listener y use los setters de entrada y salida. Traduce el efecto de los callbacks a ELF. El host replica las llamadas de ciclo de vida y el efecto observado de `Logger.info` con un literal. Están cubiertas las prioridades Bukkit NORMAL y HIGHEST.

| JAR original | API declarada | Prioridad | Referencia verificada |
| --- | --- | --- | --- |
| HNoJoinMessage 1.0.0 | 1.13 | HIGHEST | Paper 26.3 build 205 |
| NoJoinLeaveMessages, versión publicada 1.0, descriptor 1.0-SNAPSHOT | 1.20 | NORMAL | Paper 26.3 build 205 |

Para NoJoinLeaveMessages, el SHA-256 del JAR es `aae31ba7794f0b48e74f2ab759161dea11018d26e9856c657e533c9ae0002c37`. En Paper, el cliente se conectó y fue expulsado con el plugin activo. Los anuncios de entrada y salida reaparecieron al reiniciar el mismo mundo sin el plugin. El servidor Java imprimió los dos mensajes originales del ciclo de vida. [JAR original](https://modrinth.com/plugin/nojoinleavemessage/version/SHOpSWyu)

```bash
PUMPKIN_AOT_BUKKIT_JAR=/ruta/HNoJoinMessage-1.0.0.jar \
PUMPKIN_AOT_DISCOVERED_BUKKIT_JAR=/ruta/NoJoinLeaveMessages.jar \
  cargo +1.100.0 test --locked --lib bukkit_ -- --include-ignored
```

Las pruebas verifican caché fría y caliente para ambos JAR, cambian el efecto del callback de HNoJoinMessage modificando su bytecode y comprueban que una clase que contradice `main`, una API desconocida o una dependencia sin soporte se rechazan con el diagnóstico correspondiente. Quedan pendientes la resolución de dependencias Bukkit, múltiples clases y los puntos de entrada propios de Paper.

En Pumpkin, `run-content-aot … --bukkit plugins/NoJoinLeaveMessages.jar` activó el JAR junto a Clumps, Farmer’s Delight y Tech Reborn. El cliente Fabric recogió arroz de la olla y retiró la batería roja con 70 unidades. Después de reiniciar el mismo mundo, conservó la carga y Pumpkin reutilizó seis módulos ELF. Ninguno de los dos procesos cargó `libjvm` ni `libjli`. Los anuncios se omitieron en ambos arranques. En el segundo, `plugin unload NoJoinLeaveMessages` imprimió el mensaje original de desactivación y los anuncios volvieron al conectar y desconectar al mismo jugador.

Para comprobar que el descubrimiento funciona con un plugin nuevo, se compiló `FreshGreeting` contra Paper 26.3 build 205 y se dejó en `plugins/first-contact.jar`. `check-content-aot` seleccionó el JAR y el arranque normal generó el ELF sin `--bukkit` ni una entrada en el inventario. Un cliente Minecraft 26.3 estándar recibió `Hello, FreshProbe!` y el servidor registró `Bye, FreshProbe!` al desconectarlo. Al reiniciar se observaron los mismos avisos y se reutilizó el ELF. El proceso servidor no cargó `libjvm` ni `libjli` en ninguno de los dos arranques.

### Inventario del perfil de contenido

El lanzador busca los JAR al arrancar en `mods/` y `plugins/` de la instancia. Identifica por SHA-256 los mods admitidos y CommandBlocker, acepta los nombres de archivo elegidos por el administrador y avisa si falta un mod, hay copias duplicadas o aparece un JAR fuera del perfil. Para un mod desconocido, lee el identificador y la versión del descriptor Fabric cuando están disponibles, o indica si detectó metadatos de Forge o NeoForge. [Configuración](../../README.md#ensayo-nativo-con-tres-mods-y-un-plugin)

Antes de abrir el mundo, `check-content-aot` y `run-content-aot` leen `fabric.mod.json` de los mods admitidos y de sus JAR anidados para servidor. Validan los requisitos `depends`, las incompatibilidades `breaks` y los alias `provides` contra los mods disponibles en el servidor y los contratos de Minecraft, Fabric Loader, Java y Fabric API declarados por el perfil nativo. Tech Reborn incluye RebornCore 6.2.1 y dos copias idénticas de Team Reborn Energy 5.0.0, que se resuelven como una sola dependencia. La prueba diferencial comparó 17 predicados de versión con Fabric Loader 0.20.1. Las dependencias entre plugins Bukkit quedan pendientes.

### Dependencias Fabric con versiones alternativas

Cuando dos archivos aportan versiones distintas del mismo ID, el resolvedor selecciona candidatos que satisfacen los requisitos, incompatibilidades y alias. Los JAR instalados directamente quedan fijados. Un JAR anidado necesita un padre seleccionado. Las copias con SHA-256 idéntico comparten el candidato y se pueden obtener de cualquiera de sus padres seleccionados. Cuando las restricciones dejan varias opciones, se prefieren las versiones altas por ID, siguiendo la comparación semántica o textual del Loader. Se conserva el diagnóstico de proveedores duplicados en inventarios sin versiones alternativas.

`check-fabric-dependencies` permite examinar esa selección antes de comprobar el soporte nativo. Con los JAR originales de Desert Dimension, DimensionFixer y WorldPortal, Fabric Loader 0.20.1 y Pumpkin-Hybrid eligieron OrenoCommons 0.0.9a, OrenoConfig 0.0.6 y OrenoEvents 0.0.4. El registro de arranque de Fabric indicó que faltaba `UnifiedMixinConfigPlugin` de WorldPortal con la versión seleccionada de OrenoCommons. La generación de la dimensión se comprobó en la referencia Java. Los portales y los Mixins siguen pendientes en Pumpkin. [Artefactos fijados](../../worldgen-artifacts.lock)

La prueba de regresión cubre también una dependencia que obliga a elegir la versión anterior, un alias, un JAR que solo puede cargarse con su padre y un conflicto sin solución. Aún falta comparar las preferencias de Fabric para alias en conflicto y más clases de candidatos.

`check-content-aot` muestra la selección desde los directorios sin abrir el mundo. `prepare-content-aot` descarga los componentes que faltan y conserva las copias ya presentes aunque se hayan renombrado. Tras detectar CommandBlocker por separado, el lanzador valida el descriptor y el bytecode del JAR de anuncios que encuentre en `plugins/`. Si quedan varios candidatos, `--bukkit` permite elegir uno. El SHA-256 del JAR de anuncios forma parte de la clave de caché.

Se verificó el flujo completo con cinco nombres locales distintos para los tres mods, Fabric API y NoJoinLeaveMessages. El cliente recogió arroz de la olla, una batería de Tech Reborn y el orbe de una botella. El reinicio reabrió el mismo mundo, conservó 90 unidades en la batería y entregó los 10 XP del orbe. En ambos arranques se verificaron seis módulos ELF y la ausencia de JVM, y el segundo reutilizó los seis archivos de caché.

Con el resolvedor de dependencias activo se repitió el perfil de cuatro mods y dos plugins. En el primer arranque, el cliente Fabric retiró arroz de la olla y comprobó el bloqueo y la autorización de los comandos de Teleport Commands. Tras reabrir el mundo, conservó el hogar y volvió a verificar el filtro de CommandBlocker. El servidor reutilizó los once ELF del primer arranque y se comprobó en ambos procesos la ausencia de `libjvm` y `libjli`.

### Búsqueda nativa con lecturas del mundo

El ELF exporta `pumpkin_aot_safe_block_pos` y ejecuta `getSafeBlockPos` e `isBlockPosSafe` del JAR original de Teleport Commands. El compilador traduce el control de flujo, los enteros, los tipos admitidos de la pila y los locales, y verifica los frames `StackMapTable` del subconjunto. Las llamadas entre los dos métodos se enlazan en el módulo. Los nombres del conjunto de bloques peligrosos provienen del inicializador original. Un callback síncrono obtiene el estado de bloque de Pumpkin en cada llamada `ServerLevel.getBlockState`.

El host utiliza las formas de colisión estáticas del estado de bloque. La consulta falla si necesita un chunk descargado o un pistón en movimiento. Los bloques fuera del rango vertical se representan como aire vacío. El ABI propaga los errores de lectura y acota los bucles. La integración actual parte de una posición y un mundo válidos y devuelve coordenadas o ausencia de resultado.

- En 256 mundos sintéticos, el JAR original ejecutado en Temurin 25 y el ELF devolvieron las mismas posiciones. Coincidieron también el número y el orden de las consultas, comprobados mediante una huella de la traza. Se cubrieron todas las distancias de búsqueda, la ausencia de resultado, el agua, los bloques peligrosos y el desbordamiento de coordenadas de 32 bits.
- Alterar el radio inicial en el bytecode cambió el resultado del ELF. Las variantes de prueba verifican el diagnóstico de locales incompatibles, saltos sin frame, formas consultadas en una posición distinta y bucles sin fin.
- En un mundo de Pumpkin 26.3, con HNoJoinMessage activo, `/aotsafepos` devolvió `(8, 250, -8)` sobre piedra. Al cubrir esa posición con nieve polvo y preparar un suelo alternativo, el cliente obtuvo `(7, 249, -9)`. La consulta de una posición en un chunk descargado produjo un error. El reinicio reutilizó los tres ELF con `PATH` sin ejecutables y sin `libjvm` en el proceso.

### /worldspawn en Pumpkin

El host registra el nombre leído de `worldspawn.class` y el argumento booleano de la versión fijada de Teleport Commands. La especialización AOT valida el hash de esa clase, lee el argumento por defecto de la lambda de registro y extrae los desplazamientos de las coordenadas del bytecode de `toWorldSpawn`. El ELF decide si consulta la búsqueda compilada, si el jugador ya está en el destino o si debe moverse. Pumpkin aplica la posición y conserva la rotación del jugador.

- Ocho casos frente al `toWorldSpawn` de Temurin 25 con objetos de prueba reprodujeron la decisión, las coordenadas y el número de consultas. Incluyeron la coincidencia de coordenadas en otro mundo, la ausencia de un destino y la omisión de la búsqueda en modo directo.
- En Pumpkin 26.3 con HNoJoinMessage activo, un cliente se movió de `(14, 250, -8)` a la posición segura `(7, 249, -9)` con `/worldspawn`. Repetir el comando mantuvo la posición. Con el punto de aparición desplazado fuera del alcance de un suelo seguro, `/worldspawn false` mantuvo al jugador en el sitio y mostró el mensaje de ayuda. Con el punto de aparición restaurado, `/worldspawn true` lo movió a `(8, 250, -8)`.
- La instancia compiló cuatro ELF y los reutilizó después de reiniciar con `PATH` vacío. Se comprobó la ausencia de `libjvm` en ambos procesos.

El registro del comando, los mensajes en inglés y la entrega a la API de movimiento son adaptaciones del host. Quedan pendientes las traducciones y los efectos de sonido y partículas de `tools.Teleporter`, así como la equivalencia de autorización Bukkit dentro y fuera del mismo mundo. La prueba en juego cubre movimiento dentro del Overworld. La ruta entre mundos delega en el mecanismo existente de Pumpkin.

### Autorización de /worldspawn con CommandBlocker

El perfil fija el JAR original de CommandBlocker 1.7.2 y especializa el listener `PlayerCommandPreprocessListener` en un ELF. El separador, el permiso y el valor de cancelación se extraen de su bytecode. El módulo recorre las reglas y decide cuándo interrumpir el evento. Pumpkin resuelve el permiso, aplica la cancelación antes de despachar el comando y envía el mensaje. Se utiliza el mismo nombre de comando que resolverá el dispatcher, incluidas sus reglas para barras iniciales. El directorio de la instancia contiene el archivo de configuración y el permiso del host es `CommandBlocker:commandblocker.bypass`, concedido por defecto a operadores. [JAR original fijado](../../aot-artifacts.lock)

El perfil admite `Mode` con `BLACKLIST` o `WHITELIST`, hasta 1024 reglas ASCII en `Commands` y mensajes planos opcionales en `Message` y `ActionBar`. Se aplica a comandos recibidos directamente de jugadores. La consola, autocompletado, MiniMessage, sonido, recarga dinámica y otros listeners del JAR están fuera de este perfil.

- El listener original, ejecutado en Temurin 25 con objetos de prueba de Bukkit, y el ELF coincidieron en diez casos. La prueba cubrió coincidencias por argumentos, ambas listas y el permiso de excepción.
- En Pumpkin 26.3, un cliente Java 26.3 ejecutó `/worldspawn` y sus variantes con argumento y barra adicional. CommandBlocker bloqueó las tres entradas, el cliente recibió el mensaje y el jugador conservó su posición `(14, 250, -8)`. Al conceder permiso de operador, el mismo comando lo movió a `(7, 249, -9)`. Tras retirar ese permiso y descargar el plugin, `/worldspawn` también volvió a funcionar.
- El host ejecutó cinco ELF, incluidos los de Teleport Commands, HNoJoinMessage y CommandBlocker. En el reinicio los reutilizó con `PATH` vacío y sin `libjvm` cargada en el servidor.

### CommandBlocker junto a los tres mods Fabric

El lanzador detecta el JAR original de CommandBlocker 1.7.2 en `plugins/` y lo activa junto al plugin de anuncios. El host comparte el cargador y el filtro nativo con el piloto de Teleport Commands. Al preparar la instancia con `--command-blocker`, el lanzador descarga el JAR si falta y crea su configuración de ejemplo si todavía no existe. Un `Mode` inválido detiene el arranque antes de abrir el mundo.

Se comparó el mismo archivo de configuración y el mismo JAR con un cliente real en Paper 26.3 build 205 y en el perfil nativo de Fabric 26.3. Con el permiso de operador retirado, `/msg` y `/tell` devolvieron el mensaje del filtro y no entregaron el mensaje privado. `/me` se ejecutó con normalidad. Al conceder permiso de operador, el mensaje privado llegó. Después de retirar el permiso y descargar CommandBlocker en Pumpkin, el comando volvió a funcionar.

En Pumpkin se usaron Clumps, Farmer’s Delight, Tech Reborn, NoJoinLeaveMessages y CommandBlocker. El cliente recogió arroz y cargó la batería. Tras reiniciar el mismo mundo, recuperó la batería con 50 unidades y recogió los 11 XP del orbe guardado. Se comprobó la supresión del anuncio de entrada y el estado del filtro durante los dos arranques. El servidor reutilizó los siete módulos ELF y carecía de JVM en ambos procesos. [Configuración del perfil](../../README.md#ensayo-nativo-con-tres-mods-y-un-plugin)

### Teleport Commands y CommandBlocker en el perfil de contenido

`prepare-content-aot <instancia> --teleport-commands --command-blocker` instala Teleport Commands 1.3.5 y CommandBlocker 1.7.2 en el perfil Fabric 26.3. El lanzador reconoce el mod por el SHA-256 fijado y muestra su ruta con `check-content-aot`. El host comparte con el piloto de teletransporte los cuatro módulos AOT de redondeo de coordenadas, búsqueda segura, aparición del mundo y hogares. El archivo `TeleportCommands/storage.json` se guarda dentro del mundo que usa el host.

Para probar la interacción, añade `/worldspawn` y `/sethome` a `Commands` en `plugins/CommandBlocker/config.yml` con `Mode: BLACKLIST`. Desde un cliente Fabric conectado, prueba ambos comandos primero como jugador normal y luego con permiso de operador. Si se permite `/sethome`, vuelve al hogar con `/home <nombre>` después de reiniciar el mismo mundo. [Instalación](../../README.md#ensayo-nativo-con-tres-mods-y-un-plugin)

En el perfil con Clumps, Farmer’s Delight, Tech Reborn y HNoJoinMessage, el lanzador detectó Teleport Commands en `mods/hogares.jar`. CommandBlocker denegó `/worldspawn true` y `/sethome blocked` al jugador normal. Las consultas del servidor confirmaron que conservó su posición y el archivo de hogares seguía sin cambios. Con permiso de operador, guardó `Station`, se movió a `(4.5, 150, 5.5)` con `/worldspawn true` y volvió a `(12.5, 150, 5.5)` con `/home station`. Un cliente de las mismas versiones obtuvo las mismas coordenadas en Fabric Java con los cuatro mods originales. En esa referencia y en Pumpkin coincidieron el nombre, el destino y el hogar predeterminado. Las dos sesiones locales usaron UUID distintos para el mismo nombre en modo sin autenticación.

El cliente también retiró arroz de la olla en el arranque en frío. Tras guardar y reiniciar Pumpkin, el mismo jugador recuperó su hogar, el filtro siguió bloqueando ambos comandos y `/worldspawn true` volvió a funcionar para el jugador normal al descargar CommandBlocker. Los dos procesos servidor cargaron once ELF sin `libjvm` ni `libjli`. El segundo conservó los once archivos de caché y arrancó con solo `sha256sum` en `PATH`. El arranque de una instancia previa sin Teleport Commands se comprobó con sus siete módulos.

### Hogares persistentes en Pumpkin

El host registra `/sethome <nombre>`, `/home` y `/home <nombre>` a partir de los literales de `home.class` del JAR fijado. La especialización AOT extrae la condición que asigna el primer hogar como predeterminado y los offsets de centrado. El ELF decide si corresponde mover al jugador y devuelve el destino. Pumpkin aplica el movimiento y el host procesa los comandos de hogar en el orden en que se aceptan.

El host lee el formato original `TeleportCommands/storage.json` dentro del mundo. Las escrituras se ejecutan fuera del tick, sincronizan un archivo temporal y sustituyen el JSON de forma atómica. Se conservan los warps, los demás jugadores y los campos adicionales.

- La prueba diferencial ejecutó los métodos originales con Temurin 25 y objetos de prueba. Verificó el primer hogar como predeterminado, duplicados con distinta capitalización, nombre con espacios, ambos destinos centrados y la respuesta al estar ya en el hogar.
- Un cliente Minecraft 26.3 comprobó que CommandBlocker podía impedir un guardado. Después guardó dos hogares sobre un JSON generado por la referencia Java, comprobó el rechazo de un duplicado y volvió al hogar nombrado y al predeterminado. Tras reiniciar, repitió ambos movimientos en el Overworld y el JSON conservó los jugadores y warps previos.
- El host compiló seis ELF en el arranque en frío. Los reutilizó con `PATH` vacío y se comprobó que el proceso servidor carecía de `libjvm` durante los tres arranques. HNoJoinMessage y CommandBlocker se cargaron en la misma instancia.

La prueba en juego cubre el guardado en condiciones normales y el reinicio ordenado. Quedan por verificar el teletransporte entre dimensiones y los efectos del mod. Los comandos para listar, borrar y cambiar el hogar predeterminado quedan pendientes.

### Reducción de experiencia de Clumps

El compilador enlaza los Mixins de Clumps desde `fabric.mod.json` antes de leer `MixinExperienceOrb.class`. Resuelve los sitios `invokedynamic` de `clumps$resolve` mediante `BootstrapMethods`, identifica la multiplicación del mapeador y el acumulador `Integer.sum`, y emite un bucle `i32` con Cranelift. El ELF devuelve el total con el desbordamiento de Java, el valor por defecto para un mapa vacío y el resultado de la comparación con cero. El ABI recibe pares de valor y cantidad con claves distintas. [Artefactos fijados](REFERENCE.md#clumps-en-la-referencia-fabric-263)

El oráculo invoca el Mixin aplicado a un `ExperienceOrb` real de Fabric 26.3 en Temurin 25.0.5. El ELF coincidió en 264 casos, incluidos el mapa vacío, la suma de orbes de 3 y 7 XP y los desbordamientos del producto y del acumulador. La prueba Rust compara también el SHA-256 de la traza generada por el oráculo para los 256 mapas deterministas. [Oráculo Java](../../tests/fixtures/ClumpsOracle.java)

```bash
JAR=/ruta/Clumps-fabric-26.3-26.3.2.jar
cargo run --locked -- aot-clumps-resolve "$JAR" .local/clumps-aot 3:1 7:1
PUMPKIN_AOT_CLUMPS_JAR="$JAR" cargo test --locked --lib clumps_reduce_matches -- --include-ignored
```

El comando imprime `10:true`. En Linux x86-64, la primera invocación enlazó y cargó el ELF con un `PATH` que contenía solo las herramientas de enlace. La segunda devolvió `-2:false` para `2147483647:2` y reutilizó el mismo ELF con `PATH` vacío. La traza del cargador dinámico confirmó la carga del módulo y la ausencia de `libjvm`.

Para repetir el oráculo Java, usa una instancia desechable de Fabric 26.3 preparada según la referencia y arráncala una vez para obtener sus bibliotecas. Desde este crate, con el JDK 25 en `PATH`:

```bash
ref=/ruta/absoluta/a/la/referencia-fabric
oracle=$(mktemp -d)
mkdir "$oracle/classes"
api="$ref/mods/fabric-api-0.166.2+26.3.jar"
unzip -p "$api" 'META-INF/jars/fabric-lifecycle-events-v1-*.jar' > "$oracle/lifecycle.jar"
unzip -p "$api" 'META-INF/jars/fabric-api-base-*.jar' > "$oracle/api-base.jar"
libs=$(find "$ref/libraries" -type f -name '*.jar' -print | paste -sd :)
classpath="$ref/mods/*:$oracle/lifecycle.jar:$oracle/api-base.jar:$ref/versions/26.3/server-26.3.jar:$libs"
javac -proc:none -cp "$classpath" -d "$oracle/classes" tests/fixtures/ClumpsOracle.java
cat > "$oracle/classes/fabric.mod.json" <<'JSON'
{"schemaVersion":1,"id":"clumps_oracle","version":"1.0.0","environment":"server","entrypoints":{"server":["compat.oracle.ClumpsOracle"]},"depends":{"clumps":"26.3.2","fabric-lifecycle-events-v1":"*"}}
JSON
jar --create --file "$ref/mods/clumps-oracle.jar" -C "$oracle/classes" .
(cd "$ref" && java -jar fabric-server.jar nogui)
```

El servidor imprime 264 líneas con el prefijo `CLUMPS_ORACLE` y dos casos con el prefijo `CLUMPS_MERGE`. Para la fusión, el compilador valida `Integer.sum` en el bootstrap de `merge` y `Math.min` para la edad. El host ordena los pares por valor y el nuevo símbolo `pumpkin_aot_clumps_merge` compacta las repeticiones en el mismo búfer. La prueba observó en Java y en el ELF `{3: 3, 7: 1}`, edad 17 y un total de 16 XP. Con `i32::MAX + 1` en la cantidad de orbes del mismo valor, ambos dieron `-2147483648`. [Contratos de integración](REFERENCE.md#contrato-pendiente-en-pumpkin)

### Selección de Mixins de Clumps por entorno

El enlazador del crate lee el descriptor Fabric y las configuraciones Mixin activas para servidor. Comprueba la dependencia de Minecraft 26.3 y verifica que `MixinExperienceOrb` y `ExperienceOrbAccess` declaren `net.minecraft.world.entity.ExperienceOrb` como destino. El adaptador de orbes de Pumpkin proporciona los puntos de integración para esos dos bytecodes, cuyos hashes están fijados. Los mappings Mojang del JAR original permiten usar el destino por nombre. El perfil rechaza un refmap incluido en el JAR, opciones Mixin adicionales y cambios en el conjunto de clases activas.

En una copia de ensayo, renombrar el JSON y actualizar su ruta en `fabric.mod.json` mantuvo la huella de los 256 casos deterministas en Fabric. El compilador nativo siguió la misma ruta declarada y devolvió 10 para dos orbes de 3 y 7 XP. Una copia que declaró la configuración solo para cliente dejó de aplicar Clumps a `ExperienceOrb` en Fabric. Pumpkin rechazó esa copia antes de publicar un ELF. Con los JAR originales del perfil, el host fusionó dos orbes de 3 y 7 XP en ambos arranques. Reutilizó los siete módulos en el segundo y ambos procesos carecían de JVM. El soporte de esta fase cubre el enlace por nombre de las dos clases de Clumps. Quedan el remapeo, las transformaciones dinámicas y la resolución de recursos entre JAR. [Enlazador](../../src/aot/fabric_mixins.rs) · [Regresión](../../src/aot/tests.rs)

El ensayo de recarga usó una copia Anvil del mundo con el orbe guardado. En la primera prueba, el jugador apareció junto al orbe y lo recogió antes de la consulta. Su archivo de jugador registró 10 XP. Al repetir con el punto de aparición alejado del orbe, la consola confirmó `clumpedMap: {3: 1, 7: 1}` y `Value: 10s`. El cliente Fabric pasó de nivel 0 a nivel 1 con tres puntos al tocar el orbe. El selector confirmó entonces que la entidad había desaparecido.

### Migración experimental de un orbe de Clumps

Se probó en una copia aislada de Pumpkin 26.3 con un punto de extensión genérico para decorar orbes al crearlos o cargarlos. El adaptador reside en el host de compatibilidad. Pumpkin lleva el tick, carga y guarda el Anvil y aplica la recogida. El adaptador lee los pares de `clumpedMap` y usa el ELF del JAR fijado para calcular el total. La compilación habitual de Pumpkin Hybrid sigue la API upstream. [Parche reproducible](experiments/clumps-orb-migration.patch)

- El host cargó una copia del mundo de la referencia Fabric 26.3 con un solo orbe fusionado. Al observar su chunk desde un cliente, la consola de Pumpkin leyó `{3: 1, 7: 1}` y `Value: 10s`. El orbe conservó los mismos datos tras un cierre ordenado y un segundo arranque.
- Teleport Commands y HNoJoinMessage compartieron el proceso con el ELF de Clumps. El host cargó seis ELF en ambos arranques y reutilizó la caché con `PATH` vacío en el segundo. Los mapas de memoria del proceso servidor no contenían `libjvm`.
- En el segundo arranque, el cliente Minecraft 26.3 pasó de cero experiencia a nivel 1 con 3 puntos tras tocar el orbe. El selector de Pumpkin confirmó que la entidad desapareció.

Para repetir la prueba, ejecuta desde el workspace de compatibilidad con Rust 1.100.0 y un enlazador C. El script aplica el parche del motor al worktree que crea y compila el adaptador del host.

```bash
cargo +1.100.0 build --locked --release -p pumpkin-hybrid-compat
clumps_host=$(bash tools/build-clumps-host.sh .local/clumps-host)
./target/release/pumpkin-hybrid-compat prepare-aot .local/pumpkin-clumps --clumps
```

Para probar la migración, prepara una instancia desechable con una **copia** del mundo Fabric después de fusionar y guardar el orbe de la referencia, antes de que un jugador lo recoja. Configura `[world.chunk]` con `type = "anvil"` y arranca la instancia.

```bash
./target/release/pumpkin-hybrid-compat run-aot .local/pumpkin-clumps "$clumps_host" --clumps
```

Haz que un cliente observe el chunk desde `8.5 120.2 8.5`, consulta el NBT con los comandos de la referencia y reinicia. Tras volver a conectar, mueve al jugador a `8.5 120.2 1.5` y comprueba su XP. [Mundo y comandos de referencia](REFERENCE.md#clumps-en-la-referencia-fabric-263)

### Fusión experimental de orbes nuevos en Pumpkin

El mismo host ejecuta el callback de los orbes antes de su movimiento. En Minecraft 26.3, `scanForMerges` usa una ampliación de 0,5 bloques alrededor del orbe y se ejecuta cuando `tickCount % 20 == 1`. El adaptador declara ese alcance al planificador de islas de Pumpkin y usa su índice espacial. El ELF combina las cantidades de cada valor y decide qué edad retener. Pumpkin retira el orbe absorbido, actualiza el valor sincronizado y serializa el mapa junto al orbe superviviente. La transferencia comprueba que ambos orbes siguen vivos y se excluye con la captura NBT y la retirada de entidades de un chunk. El bloqueo se libera antes de la E/S. [Parche reproducible](experiments/clumps-orb-migration.patch)

En una instancia con el host anterior y un cliente en modo espectador, se invocaron dos orbes en el mismo punto y un tercero separado. La consola contó un solo orbe etiquetado `compat_orb`, con `clumpedMap: {3: 1, 7: 1}` y `Value: 10s`. El orbe de control conservó `Value: 7s`. Tras reiniciar con caché caliente, ambas consultas dieron el mismo resultado. El cliente cambió a supervivencia, recogió el orbe fusionado y pasó de cero XP a nivel 1 con 3 puntos. El servidor cargó seis ELF, incluido el de Clumps, y los dos arranques se ejecutaron sin `libjvm`.

La prueba usó este suelo y estas posiciones en un chunk observado. Para repetirla en un mundo desechable, mantén al cliente en modo espectador hasta la recogida.

```text
setblock 8 249 -8 minecraft:cobblestone
setblock 13 249 -8 minecraft:cobblestone
summon minecraft:experience_orb 8.5 250.2 -7.5 {Value:3s,Tags:["compat_orb"],NoGravity:1b}
summon minecraft:experience_orb 8.5 250.2 -7.5 {Value:7s,Tags:["compat_orb"],NoGravity:1b}
summon minecraft:experience_orb 13.5 250.2 -7.5 {Value:7s,Tags:["far_orb"],NoGravity:1b}
execute if entity @e[type=minecraft:experience_orb,tag=compat_orb]
data get entity @e[type=minecraft:experience_orb,tag=compat_orb,limit=1] clumpedMap
data get entity @e[type=minecraft:experience_orb,tag=far_orb,limit=1] Value
```

El lanzador instala el JAR fijado y activa Clumps con `--clumps` usando el host experimental.

También se ejecutó la prueba con `prepare-aot` y `run-aot`, activando juntos `--clumps` y `--command-blocker`. Se descargaron los cuatro JAR, se rechazó un JAR de Clumps alterado y se repitió la recogida con el cliente tras reiniciar. El servidor reutilizó siete módulos AOT. El `PATH` del lanzador en ese arranque sólo contenía `sha256sum`. [Configuración del perfil](../../aot-artifacts.lock)

Una segunda prueba colocó tres orbes en `x=15.95`, `x=16.20` y `x=15.70` en ese orden, con pares `[3, 2]`, `[7, 3]` y `[3, 1]`. Se usó `tick freeze` durante la creación y `tick step 1` para ejecutar el primer tick. Fabric 26.3 y el host experimental dieron `clumpedMap: {3: 3, 7: 3}`, `Count: 3` y `Value: 30s`. Dentro de cada sección, el host usa el orden del índice de Pumpkin. El coste de la sincronización bajo carga queda por medir.

### Fusión de Clumps al generar experiencia

Cada porción de experiencia busca un orbe vivo dentro de un cubo unitario antes de crear una entidad. El adaptador usa el índice espacial de Pumpkin y el ELF de Clumps para incorporar la porción, actualizar el valor sincronizado y reiniciar la edad. La mutación del orbe y la lectura al recogerlo se realizan bajo la exclusión que Pumpkin usa para las capturas de entidades. El compilador verifica los límites del cubo, la suma y el reinicio de edad en el bytecode de `tryMergeToExisting`. [Casos de referencia](REFERENCE.md#fusión-al-generar-experiencia-en-fabric)

En el checkout aislado del perfil de contenido, ejecuta el host sin `--serve` en un directorio nuevo con el JAR de Farmer’s Delight y `--clumps /ruta/Clumps-fabric-26.3-26.3.2.jar`. La prueba llama a la ruta normal de generación de Pumpkin y busca la marca `CLUMPS_WORLD_AWARD_OK` antes de cerrar el mundo. La comparación cubre los cuatro casos de Fabric en el mismo tick, incluidos el orbe previo de edad 42, el candidato fuera de alcance y una entrega de cero XP.

En una partida con los tres mods y HNoJoinMessage, una botella encantada añadió 8 XP a un orbe de 3. Pumpkin guardó `{1: 1, 3: 1, 7: 1}` y `Value: 11s`. Tras reiniciar, el mismo cliente recuperó la batería de Tech Reborn con 60 unidades y recogió los 11 XP, que equivalen a nivel 1 y 4 puntos. La entidad desapareció al recogerla. Ambos arranques cargaron seis módulos ELF sin JVM y el segundo reutilizó los seis artefactos. En la misma partida, el cliente retiró dos arroces cocinados de la olla.

### Mending al recoger orbes de Clumps

El módulo ELF exporta `pumpkin_aot_clumps_mend` a partir del cálculo de `lambda$clumps$repairPlayerItems$0`. Verifica la clase del Mixin y el proveedor Fabric del JAR. Para el encantamiento Mending de Minecraft 26.3, calcula la durabilidad disponible y el coste de la reparación con la división entera de Java. El adaptador procesa las porciones originales del orbe. Cuando una pieza queda reparada con XP sobrante, Pumpkin puede aplicarlo a otra pieza equipada. Cuando ya no hay equipo elegible, se suma la experiencia restante de las porciones y se entrega al jugador.

Pumpkin selecciona los objetos, conserva su evento de reparación y sincroniza el inventario. El parche se aplica en el checkout aislado de ambos hosts y mantiene la ruta de reparación vanilla existente. La prueba cubre el encantamiento estándar, sin listeners Fabric de los eventos de XP o reparación de Clumps. Queda por comprobar el reparto con tamaños de porción mixtos cuando el orden del mapa cambia la reparación entre varias piezas. [Parche aislado](experiments/clumps-mending-player.patch) · [Comparación con Fabric](REFERENCE.md#mending-al-recoger-orbes-de-clumps-en-fabric)

```bash
PUMPKIN_AOT_CLUMPS_JAR=/ruta/Clumps-fabric-26.3-26.3.2.jar \
  cargo +1.100.0 test --locked --lib clumps_ -- --include-ignored
```

El perfil de contenido con Clumps, Farmer’s Delight, Tech Reborn y HNoJoinMessage reprodujo los cuatro casos en una partida con un cliente Fabric. Se verificó la durabilidad por separado en la mano secundaria y el XP con la consulta del servidor. Tras reiniciar el mismo mundo, ambos picos seguían reparados y el jugador conservaba su punto de XP. Los dos procesos cargaron seis módulos nativos y carecían de `libjvm` y `libjli`. El segundo arranque reutilizó los seis archivos de caché.

### Decisiones de la olla de Farmer’s Delight

El compilador lee `CookingPotBlockEntity.class` del JAR 26.3-3.6.30 Refabricated. La clase fijada tiene SHA-256 `95616c7f73bdf9d72a224665ca5cf4368cc8e9b0961040085cee6e544c0d41da`. La especialización extrae de `cookingTick` y `processCooking` los incrementos, el reinicio y los límites del enfriamiento. El ELF actualiza el progreso y devuelve si toca completar la receta. Un segundo símbolo decide si la comida espera, se transfiere a la salida o se sirve usando el inventario de recipientes.

La prueba comparó once estados de progreso y cuatro decisiones de salida con las observaciones del JAR original en Fabric 26.3. Se cubrieron la pérdida de calor, la ausencia de receta, el cambio de duración, el desbordamiento de enteros Java, el consumo de arroz al llegar al umbral y las salidas con y sin cuenco. [Casos medidos en Fabric](REFERENCE.md#transiciones-de-cocción-en-un-tick)

```bash
jar=/ruta/FarmersDelight-26.3-3.6.30+refabricated.jar
cargo run --locked -- aot-pot-tick "$jar" .local/pot-aot 98 100 true true 100
cargo run --locked -- aot-pot-tick "$jar" .local/pot-aot 99 100 true true 100
cargo run --locked -- aot-pot-tick "$jar" .local/pot-aot 9 100 false false -
PUMPKIN_AOT_FARMERS_JAR="$jar" cargo test --locked --lib cooking_pot_transitions -- --include-ignored
```

Las tres órdenes devuelven `99:100:false`, `0:100:true` y `7:100:false`. El ELF se abrió con el enlazador disponible en frío y se reutilizó con `PATH` vacío en caliente. El proceso no cargó `libjvm`. Una clase alterada se rechazó antes de publicar un artefacto.

El módulo recibe calor, inventario y receta ya resueltos por el motor. La ejecución en Pumpkin requiere registrar el bloque y los ítems del mod, despachar el tick de la entidad de bloque y aplicar sus operaciones de inventario. La salida del módulo todavía es una decisión y no una mutación verificada del mundo.

### Recetas e inventario de la olla

El adaptador lee las 28 recetas de olla del JAR original. Resuelve coincidencias sin orden para identificadores, etiquetas y alternativas de Fabric. La etiqueta plana `c:crops/rice` se leyó del JAR y la receta de arroz aportó el ingrediente, el tiempo y el ítem resultante. Para los ítems, el adaptador acepta un resolvedor con los límites de pila y los recipientes que devuelve cada uno. Las ranuras de comida, recipientes y salida se obtienen de `useStoredContainersOnMeal`.

La prueba del adaptador reproduce los cambios de NBT observados en Fabric con arroz y estofado de champiñones. Comprueba el consumo de ingredientes y cuencos, la entrega del plato y el aumento del contador de la receta de arroz de 4 a 5. También verifica el enfriamiento sin cambios de inventario, la conservación de campos adicionales y el rechazo sin alteración del NBT si faltan datos del registro. [Referencia Fabric](REFERENCE.md#transiciones-de-cocción-en-un-tick)

```bash
PUMPKIN_AOT_FARMERS_JAR=/ruta/FarmersDelight-26.3-3.6.30+refabricated.jar \
  cargo test --locked --lib -- --include-ignored cooking_pot_nbt
```

El adaptador admite pilas sin componentes personalizados y recetas cuyos ingredientes se consumen sin dejar recipientes. El menú utiliza los ingredientes del JAR para las recetas con resultado registrado. El lector de recetas y el adaptador pueden verificarse sin arrancar el servidor ni instalar una JVM.

### Sidra de manzana de Farmer’s Delight

El host registra `farmersdelight:apple_cider`. Extrae el límite de pila de `ModItems.drinkItem` y la duración de Absorción I del inicializador de `FoodValues$ConsumableValues`, verificando las clases originales. Dos manzanas y una unidad de azúcar producen una sidra con el ELF de la olla. Una botella de cristal pasa de la ranura de recipientes al resultado embotellado. El motor ejecuta el consumo, aplica el efecto y devuelve la botella vacía en supervivencia. [Referencia Fabric](REFERENCE.md#sidra-de-manzana-en-fabric)

En la prueba de inventario, un cuenco se conserva en la ranura de recipientes y la sidra espera en la ranura interna de comida hasta que se coloque una botella.

Con cuatro mods y dos plugins, un cliente Fabric insertó los ingredientes por el menú original, recogió una sidra de la ranura de salida y bebió en supervivencia. Observó Absorción I con 1198 ticks restantes y recuperó la botella vacía en la mano. Al reiniciar, la olla y la botella volvieron a aparecer y se reutilizaron los once ELF sin JVM. HNoJoinMessage suprimió el anuncio de entrada en ambos arranques. Queda pendiente la prioridad del efecto si el jugador ya tiene un nivel de absorción superior.

### Tick y reinicio en un mundo de Pumpkin

En una copia aislada del [borrador de registros dinámicos](https://github.com/Pumpkin-MC/Pumpkin/pull/3887), el ensayo registra `farmersdelight:cooking_pot`, `farmersdelight:rice` y `farmersdelight:cooked_rice`. El motor crea la entidad al colocar el bloque. El ensayo carga dos inventarios de prueba y ejecuta `Server::tick_worlds`. La entidad consulta el calor de la hoguera y llama al ELF preparado desde el JAR original. Pumpkin guarda la entidad y el chunk en Anvil. [Registro de propiedades](REFERENCE.md#registros-y-paleta-de-la-olla) · [Parche de entidades de bloque](experiments/dynamic-block-entities.patch)

- Sobre la hoguera, un tick llevó `CookTime` de 99 a 0, consumió un arroz y un cuenco, sirvió el arroz cocinado en la ranura 8 y subió el contador de usos de 4 a 5.
- Sin calor, `CookTime` bajó de 9 a 7. El inventario y el contador conservaron sus valores.
- Tras reiniciar se recuperaron la salida, el contador, el progreso y `support=handle` de la olla fría. Otro tick hizo avanzar la olla caliente a 1 y enfrió la otra a 5. Al reemplazar la olla fría por aire desapareció su entidad.

El primer proceso compiló el ELF con herramientas de enlace en `PATH`. El reinicio utilizó la caché con `PATH` vacío. El cargador registró el mismo módulo nativo en ambos procesos, sin cargar `libjvm`. El crate de prueba cubre dos casos de arroz en un mundo sin jugadores. En modo servidor, un cliente Fabric recibió los estados de la olla, abrió su menú original y recogió el arroz de la ranura 8 con un clic normal. La consola confirmó que quedó un arroz crudo en la ranura 0 y un cuenco en la 7. El clic usa la sesión de inventario del motor y comparte el mismo NBT que actualiza el tick. [Crate de prueba](../../tests/experiments/cooking-pot-world/src/main.rs) · [Conexión Fabric](REFERENCE.md#conexión-experimental-de-un-cliente-fabric)

Desde el checkout de `feature/compat-runtime`, sustituye la ruta del JAR por la del [artefacto fijado](REFERENCE.md#tres-mods-en-una-instancia-fabric-263) y ejecuta el ensayo en un directorio nuevo.

```bash
repo=$(git rev-parse --show-toplevel)
jar=$(realpath /ruta/al/FarmersDelight-26.3-3.6.30+refabricated.jar)
trial=$(mktemp -d)
host=$(CARGO_TARGET_DIR="$trial/target" bash "$repo/pumpkin-hybrid-compat/tools/build-content-host.sh" "$trial/engine")
mkdir "$trial/run"
cd "$trial/run"
"$host" "$jar"
"$host" "$jar" --reload
```

Para reproducir la conexión, usa otro directorio vacío, ejecuta el mismo binario con `"$jar" --serve 25593` y conecta un cliente Minecraft 26.3 con Fabric Loader 0.20.1, Fabric API y el mismo Farmer’s Delight a `127.0.0.1:25593`. El servidor registra el acuse de Fabric. Teletransporta al jugador con `tp <jugador> 1.5 150 3.5 180 34`, pulsa la olla de `1 150 1` con la mano vacía y recoge el primer arroz servido. Usa `data get block 1 150 1 Inventory` para comprobar las ranuras. La segunda olla está en `3 150 1`. El modo de prueba escucha en loopback.

### Mayús + clic en la olla de Farmer’s Delight

La especialización lee `CookingPotMenu.class` del mismo JAR fijado y extrae los rangos y el sentido de recorrido de `quickMoveStack`. Cranelift genera el símbolo de enrutamiento en el ELF de la olla. El host aplica cada movimiento con las ranuras y operaciones de inventario de Pumpkin. La clasificación de recipientes consulta la etiqueta del JAR y el campo `Container` de la entidad. Los clics de la misma olla y su tick se serializan durante la mutación. [Enrutamiento AOT](../../src/aot/cooking_pot.rs)

El ensayo abre la olla de `5 150 1` con un cliente Fabric. Prepara el inventario del jugador con `clear <jugador>`, `give <jugador> farmersdelight:rice 3` y `give <jugador> minecraft:bowl 4`. Desde `5.5 150 2.5`, abre la olla con la mano vacía. Usa Mayús + clic en la salida, el arroz del jugador, los cuencos del jugador dos veces, el arroz de la ranura 1 de la olla y la comida de la ranura 6. La sonda de cliente automatiza la secuencia con `-Dpumpkin.probe.quickmove=true`. Comprueba ambos inventarios con `data get block 5 150 1 Inventory` y `data get entity <jugador> Inventory`. [Inventarios esperados en Fabric](REFERENCE.md#mayús--clic-en-la-olla) · [Sonda del cliente](../../tests/fixtures/cooking-pot-client/MenuProbe.java)

Con el manejador anterior y la misma escena, el primer clic dejó ambos inventarios intactos. El perfil actualizado con Clumps, Farmer’s Delight, Tech Reborn, NoJoinLeaveMessages y CommandBlocker produjo los mismos inventarios que Fabric. Tras guardar, reiniciar y volver a conectar el cliente, el servidor conservó ambos inventarios y reutilizó los siete ELF de caché. El proceso servidor carecía de `libjvm` y `libjli` en ambos arranques.

El alcance cubre el arroz, los cuencos y las pilas simples del ensayo.

### Experiencia al retirar el resultado de la olla

El compilador identifica en `CookingPotBlockEntity.splitAndSpawnExperience` la multiplicación en precisión `float`, la parte entera, la comparación de la fracción con una tirada aleatoria y el incremento. Cranelift añade la decisión al ELF de la olla. Las tasas proceden del campo `experience` en las recetas del JAR. Al retirar comida de la ranura 8, el host resuelve `RecipesUsed`, calcula una recompensa por receta conocida y vacía el contador. Pumpkin genera los orbes en la posición del jugador mediante la misma ruta de experiencia que usa Clumps. [Código del módulo](../../src/aot/cooking_pot.rs)

Con una copia Anvil del mundo de referencia de Fabric, el host anterior permitió retirar arroz, conservó `RecipesUsed` y concedió cero puntos. El host actualizado reprodujo los 10 puntos de la primera retirada con cursor, mantuvo el total al retirar la segunda porción y entregó otros 10 con Mayús + clic en la segunda olla. La consola confirmó cuatro arroces en el inventario y los dos contadores vacíos. Tras guardar, reiniciar y reconectar, el jugador conservó los 20 puntos acumulados. Ambos contadores seguían vacíos. El servidor ejecutó siete módulos nativos con los tres mods y dos plugins, sin JVM, y reutilizó los siete archivos en el segundo arranque. [Preparación y resultado en Fabric](REFERENCE.md#experiencia-de-la-olla-en-fabric)

La entrega cubre la retirada con el cursor y Mayús + clic. Quedan el desbloqueo de recetas, `ItemStack.onCraftedBy`, el recetario y la automatización.

### Rotura y recolocación de la olla

El JAR de Farmer’s Delight excluye la ranura 6 de `getDroppableInventory`. Su tabla de botín copia `farmersdelight:meal` y `farmersdelight:container` al ítem de la olla. El host usa el ciclo de vida de entidades de bloque de Pumpkin para copiar esos componentes, soltar las demás ranuras y conceder la experiencia acumulada mediante el ELF de la olla. La colocación devuelve la comida sin servir a la ranura 6 y recupera su recipiente. El parche del checkout aislado sincroniza los nombres de los componentes con Fabric y codifica pilas simples con el formato de `ItemStack.OPTIONAL_STREAM_CODEC`. [Parche aislado](experiments/fabric-cooking-pot-components.patch)

El jugador rompió con un pico de diamante la olla de una copia Anvil del mundo Fabric. Tanto en Fabric 26.3 como en Pumpkin recogió tres arroces crudos, cuatro botellas de cristal, dos arroces servidos y una olla con dos guisos de champiñones y su cuenco. Recibió siete puntos de experiencia por los 20 usos de la receta de arroz guardados antes de la rotura. La olla recolocada conservó el guiso y el cuenco en el NBT y su contador de experiencia quedó vacío. Tras reiniciar Pumpkin, el jugador conservó los siete puntos y la olla seguía cargada. El servidor reutilizó los siete ELF del perfil sin JVM. [Prueba de referencia en Fabric](REFERENCE.md#botín-y-componentes-de-la-olla)

En una segunda copia Anvil, con arroz cocido en la ranura 6 y sin `Container`, la olla recogida conservó el cuenco implícito. Al recolocar la olla, el servidor recuperó las dos porciones y el cuenco.

La prueba cubre la rotura con herramienta en supervivencia por un jugador y el contenido interno de pilas simples. Quedan por verificar la rotura en creativo, las explosiones, las pilas internas con componentes propios y el formato de nombres con estilo. Dos roturas simultáneas de la misma posición requieren que el motor resuelva qué jugador reclama el bloque antes de emitir el botín.

### Señal de comparador de la olla

El compilador baja el bytecode de `MathUtils.calcRedstoneFromItemHandler` del JAR de Farmer’s Delight a Cranelift. Comparte la construcción de bloques y la verificación de locales con el método de búsqueda de Teleport Commands. Los saltos se contrastan con `StackMapTable`, la pila viajando entre bloques se representa con parámetros tipados y las operaciones Java de punto flotante conservan el orden del JAR. El ELF recibe cantidades y capacidades por ranura desde Pumpkin. Valida índices antes de leer el inventario y limita la ejecución de bucles. El host fija las clases de inventario que definen los métodos que sustituye.

Una prueba cambia la constante de escala de 14 a 7 y observa que un inventario lleno pasa de señal 15 a 8 en un ELF nuevo. También reproduce la conversión Java de infinito negativo, rechaza un salto a mitad de una instrucción y rechaza un local de tipo distinto al declarado en el bytecode. [Compilador](../../src/aot/cooking_pot/signal.rs) · [Prueba con el JAR](../../src/aot/tests.rs)

Con una copia Anvil de la referencia de Fabric, Pumpkin dio señal 1 con una olla parcialmente llena y señal 5 con tres pilas completas de arroz. La segunda lectura atravesó un bloque de piedra. El host anterior daba 0 al leer la olla. El host actualizado restableció las dos salidas tras reiniciar y bajó la segunda a 0 al romper la olla. Se reutilizaron los siete ELF del perfil sin JVM en el proceso servidor. En otra copia, un cliente Fabric trasladó las tres pilas al inventario con Mayús + clic y observó en consola la secuencia 5, 4, 2, 0. [Oráculo Fabric](REFERENCE.md#señal-de-comparador-de-la-olla) · [Parche aislado](experiments/dynamic-comparator-output.patch)

### Generador de combustible sólido

`prepare_solid_fuel` lee la clase original de Tech Reborn 6.2.1, comprueba su SHA-256 y valida los saltos de producción y recarga en `SolidFuelGeneratorBlockEntity.tick`. Extrae el decremento de combustión y emite con Cranelift la transición que se ejecuta después de la descarga. El ELF recibe el espacio libre en el búfer, la producción configurada, los dos contadores de combustión y la duración de un posible combustible. Devuelve los contadores, la energía producida y la decisión de consumir el combustible.

La prueba diferencial verificó nueve estados con el ELF compilado en frío y reutilizado desde caché. El adaptador aplica la división por cuatro que extrae de `getItemBurnTime`, consume combustible en la ranura 0 y guarda `BurnTime`, `TotalBurnTime` y `PowerAcceptor.energy` en el formato original. El ELF devuelve también si se debe cambiar la propiedad `active`. Para repetir las pruebas del compilador y el NBT, ejecuta `cargo test --locked --lib aot::solid_fuel -- --include-ignored` con `PUMPKIN_AOT_TECH_REBORN_JAR` apuntando al JAR de la referencia. [Casos de Fabric](REFERENCE.md#transiciones-del-generador-de-tech-reborn)

Con los mismos parches aislados que usa la olla, el ensayo registró `techreborn:solid_fuel_generator` y ejecutó ambos módulos en un mundo de Pumpkin. Un tick consumió carbón y cargó 400 ticks de combustión, convirtió un cubo de lava en un cubo vacío y cargó 5.000 ticks, y mantuvo un generador con 9.995 unidades en pausa. Los tres bloques quedaron activos según la regla de Tech Reborn. Tras guardar en Anvil y reiniciar con la caché caliente, el primer tick añadió 10 unidades a los generadores que tenían espacio. El proceso servidor cargó ambos ELF sin JVM. El perfil usa la capacidad y producción predeterminadas y los proveedores de combustible de Pumpkin para pilas vanilla sin componentes personalizados.

Para repetir ese caso, añade `--generator /ruta/al/TechReborn-6.2.1.jar` antes de `--reload` en el binario del [ensayo de la olla](#tick-y-reinicio-en-un-mundo-de-pumpkin). Usa la misma opción en la primera ejecución. Con `--generator … --serve 25593`, un cliente Fabric con ambos mods reconoció el generador activo y su entidad en `9 150 1`. En esa misma sesión, la consola de Pumpkin leyó energía en el generador de `11 150 1` y arroz cocinado en la olla.

### Menú y combustible del generador

Pumpkin abre `techreborn:generator` con la API de menús extendidos de Fabric y la posición del bloque. El cliente usa su pantalla original, con las 36 ranuras del jugador, la ranura de combustible en el índice 36 y la de batería en el 37. Los clics normales actualizan la ranura en el mismo NBT del mundo que consume el tick AOT. Una extensión del ciclo de actualización del inventario transmite la energía, el tiempo restante y la duración de combustión con el formato de RebornCore. [Gancho del ensayo](experiments/fabric-menu-content-updates.patch)

En Fabric y en el perfil nativo, la sonda tomó dos carbones de la ranura 27 y los colocó en la 36. La pantalla recibió 10 unidades de energía con 399 ticks de combustión restantes y el NBT del servidor conservó un carbón. Tras guardar y abrir el mismo mundo en Pumpkin, el carbón restante, la combustión y la energía reaparecieron con los seis módulos en caché. [Sonda del cliente](../../tests/fixtures/cooking-pot-client/MenuProbe.java)

### Mayús + clic en el generador de Tech Reborn

El compilador lee `BuiltScreenHandler.shiftItemStack` de RebornCore 6.2.1, incluido en el JAR original de Tech Reborn. Valida el recorrido hacia delante y los cálculos de capacidad y emite el símbolo `pumpkin_aot_reborn_shift_stack` dentro del ELF del generador. Primero completa pilas compatibles y después ocupa ranuras libres. RebornCore ordena y une los rangos contiguos del inventario principal y la barra rápida. Pumpkin usa ese orden de ranuras, valida los ítems y sus componentes, y serializa los clics con el tick del generador.

Con la misma copia Anvil y un cliente Fabric 26.3, una pila de cuatro carbones completó el hueco de uno en el generador y dejó tres en el jugador. El host anterior conservaba los cuatro. Una zanahoria quedó en el jugador. La batería roja se movió a la ranura de carga y volvió al inventario con energía. Al retirar el carbón del generador, ambas referencias dejaron una pila de 64 y otra de tres en las mismas ranuras del jugador. La carga acumulada durante la interacción depende de los ticks transcurridos.

Al reabrir el mundo de Pumpkin, la batería conservó sus 288 unidades y el cliente volvió a trasladar el carbón en ambos sentidos. El proceso servidor reutilizó los siete ELF sin JVM. La prueba de módulo cubre capacidad limitada, orden de las dos pasadas, destinos rechazados y un rango vacío. [Secuencia de referencia](REFERENCE.md#mayús--clic-en-el-generador-de-tech-reborn)

### Control de redstone de energía de Tech Reborn

El arranque lee `RedstoneConfiguration.isActive` del RebornCore incluido en el JAR original de Tech Reborn 6.2.1 y genera el predicado dentro del ELF del generador. Verifica las tres reglas de RebornCore para `power_io`. El adaptador recibe `reborncore:set_redstone_state` cuando el jugador tiene abierto ese generador, guarda el modo en `redstoneConfig.elements.power_io` y lo sincroniza con la pantalla original. El motor consulta su propia señal vecina antes de transferir energía.

Desde un cliente Fabric 26.3 se envió el paquete original de RebornCore y se comprobó el estado que recibió el menú. Fabric y Pumpkin siguieron generando energía con `ENABLED_ON` y sin señal, mientras el depósito adyacente conservó su carga. Un bloque de redstone reanudó la transferencia. Tras seleccionar `ENABLED_OFF`, retirar el bloque volvió a permitir el paso de energía. El ensayo cubre el control de energía del generador y la transferencia directa al depósito. Los demás controles de configuración siguen pendientes. [Prueba de referencia](REFERENCE.md#control-de-redstone-de-energía-de-tech-reborn)

Al reabrir Anvil, el cliente recibió `ENABLED_OFF` y el generador volvió a bloquear la transferencia ante una señal. Seleccionar `IGNORED` reanudó el envío con la señal presente. El servidor reutilizó los siete ELF sin JVM.

### Carga de la batería roja en Pumpkin

El generador ejecuta la transferencia a vecinos y luego calcula la carga de la batería con el ELF de Team Reborn Energy, antes del tick de combustión. El compilador valida los límites de `SimpleItemEnergyStorageImpl.insert` en el JAR fijado. Pumpkin descuenta la energía del generador y actualiza el NBT de la batería bajo el mismo bloqueo. Los seis casos de Fabric coinciden durante los tres primeros ticks e incluyen una batería llena y el orden entre la unidad vecina, la batería y la combustión. [Casos de Fabric](REFERENCE.md#carga-de-la-batería-roja-de-tech-reborn)

El checkout aislado incorpora un códec para `team_reborn_energy:energy`. El guardado usa un Long no negativo con el ID original y la sesión Fabric acuerda el ID numérico para enviar el VarLong. El parche añade ese tipo al registro que se aplica al cliente en el perfil Tech Reborn. [Parche del códec](experiments/fabric-energy-component.patch)

La sonda `MenuProbe` se activa con `-Dpumpkin.probe.battery=charge`. Coloca un generador en `4 150 4`, sitúa al jugador en `4.5 150 5.5` mirando al norte y entrégale dos carbones y una batería roja. La sonda inserta el combustible y la batería, verifica el componente real de la ranura 37 y devuelve la batería cargada al inventario. Tras apagar y volver a arrancar la misma instancia con `--reload`, conecta el mismo jugador con `-Dpumpkin.probe.battery=reload` y comprueba `TECH_REBORN_BATTERY_RELOADED` frente a `TECH_REBORN_BATTERY_RETRIEVED`. [Sonda del cliente](../../tests/fixtures/cooking-pot-client/MenuProbe.java)

En el ensayo combinado, el cliente vio 32 unidades en la ranura de carga y retiró 60 tras los siguientes ticks. El inventario del servidor guardó `60L` y el cliente leyó las mismas 60 unidades al volver al mismo mundo. En esa partida también retiró el arroz de la olla y quedó un carbón en el generador. Los dos procesos cargaron seis módulos ELF y no mapearon `libjvm` ni `libjli`. En el reinicio coincidieron las rutas, los inodos y las fechas de modificación de los seis artefactos de caché.

### Transferencia directa de Tech Reborn

El ensayo con `--generator` añade `techreborn:low_voltage_su`. `prepare_energy_transfer` valida el JAR anidado Team Reborn Energy 5.0.0 y las instrucciones de extracción, inserción y confirmación de `EnergyStorageUtil.move`. Cranelift emite el cálculo del importe transferible a partir de los límites de ambos lados. El adaptador de Pumpkin aplica la comprobación de la cara, descuenta y abona el mismo importe bajo los bloqueos de ambas entidades y guarda `PowerAcceptor.energy` en Anvil. El generador transfiere la energía almacenada antes de producir la del tick actual.

Pumpkin reprodujo cuatro casos durante el tick y después de recargar el mundo. Un generador con carbón produjo 10 unidades en el tick 2 y las entregó en el tick 3. Un depósito casi lleno aceptó 3 unidades, su cara de salida rechazó la entrada y una reserva de 80 entregó como máximo 32 por tick. La ejecución en frío generó tres ELF y el reinicio cargó los tres desde caché con `PATH` vacío. Ambos procesos se verificaron sin `libjvm` ni `libjli`. [Resultados de referencia](REFERENCE.md#transferencia-a-la-unidad-de-baja-tensión)

Con `--generator … --serve 25593`, el cliente Fabric 26.3 reconoció la unidad, su entidad y `facing=east` en `2 150 7`. La propiedad se registra con el orden de estados de Java para que la traducción de IDs de Fabric conserve su orientación. `data get block 2 150 7 PowerAcceptor.energy` mostró energía positiva mientras la olla conservaba su arroz cocinado. Las comprobaciones del ELF se pueden repetir con `cargo test --locked --lib aot::energy -- --include-ignored` y `PUMPKIN_AOT_TECH_REBORN_JAR` apuntando a Tech Reborn 6.2.1.

### Aritmética de transporte por cable

`prepare_cable_tick` lee `CableTickManager.class` del JAR fijado de Tech Reborn 6.2.1. El compilador traduce las instrucciones de `dispatchTransfer@131` y `handleCableTick@222` a Cranelift con la misma pila tipada y el mismo verificador de locales. El adaptador proporciona las lecturas del mundo y la tasa del cable mediante el ABI existente. La división se emite cuando el divisor procede de un contador positivo comprobado. Pumpkin conserva el recorrido de la red y la escritura de la energía. [Referencia de cableado en Fabric](REFERENCE.md#transporte-por-cable-de-estaño)

Una prueba sobre una copia de la clase cambia `lsub` por `ladd` y comprueba que el ELF devuelve 13 en lugar de 7. Una lectura desde la segunda ranura de un `long` produce un diagnóstico con el offset de la instrucción. Con el JAR publicado, el desensamblado de las dos funciones coincide con el de la emisión anterior en x86-64. Ejecuta `cargo test --locked --lib cable_ -- --include-ignored` con `PUMPKIN_AOT_TECH_REBORN_JAR` apuntando al JAR original.

Con el mismo mundo de prueba, 64 redes de ocho tramos y un cliente Fabric 26.3 conectado, los 64 depósitos recibieron 1.040 unidades en 104 ticks tanto en Fabric sobre Java 25 como en Pumpkin. El arranque de Pumpkin compiló seis ELF y la ejecución del banco los reutilizó sin JVM. [Banco de redes](PERFORMANCE.md#redes-de-estaño-con-un-cliente-fabric-conectado)

### Red de estaño en Pumpkin

El ensayo registra `techreborn:tin_cable` y la entidad `techreborn:cable`. Generadores y cables se inscriben en una fase en serie, en el orden de registro de cada carga del mundo. En esa fase, el primer cable de una red recoge los cables cargados y sus caras conectadas. Ejecuta una fase de extracción y otra de inserción por red, llama al ELF para limitar el despacho y distribuir el resto, y guarda el búfer de cada tramo en `energy`. Las caras se vuelven a consultar en el siguiente tick. [Fase de tick aislada](experiments/ordered-block-ticks.patch)

Se probaron ambos órdenes de registro, la ruta de dos tramos, dos depósitos con capacidad disponible diferente, el rechazo por la cara de salida y el corte al romper el cable. Los búferes de dos tramos quedaron en 16 y 17 tras repartir 33 unidades. Tras reiniciar, se verificaron el estado persistido y las transferencias según el orden de registro de Pumpkin en esa carga. La secuencia exacta de alta de entidades al cargar Anvil todavía se compara por separado con Fabric. El ensayo se limita a cables secos y sin cubierta, de estaño, generadores de combustible sólido y depósitos de baja tensión.

Con el cliente Fabric conectado al [perfil completo](#tres-mods-fabric-y-un-plugin-bukkit-en-pumpkin), en `14 150 2` se verificaron la entidad original y las conexiones `east=true` y `west=true`. El depósito de `15 150 2` recibió energía. El mismo mundo recuperó los bloques y conservó la energía con los seis ELF reutilizados de caché y sin JVM en el servidor.

Pumpkin también cargó dos redes de ocho tramos desde un mundo guardado por Fabric. Minecraft 26.3 escribe los estados por defecto como cadenas dentro de las paletas de Anvil. El lector experimental las resuelve junto con las entradas que llevan propiedades, tanto para bloques vanilla como para bloques registrados desde mods. En la misma copia de mundo, cada depósito importado recibió 1.040 unidades en 104 ticks con ambos motores.

### Farmer’s Delight, Tech Reborn y HNoJoinMessage en una instancia

El ensayo de registros dinámicos comparte el cargador AOT del host y admite el JAR original de HNoJoinMessage 1.0.0 como plugin Bukkit. El gestor de Pumpkin activa sus callbacks antes de aceptar conexiones. El cliente Fabric 26.3 vio el generador y el depósito, abrió la olla y recogió el arroz de la ranura 8. En la misma sesión, Pumpkin leyó energía positiva del depósito y el ELF del plugin suprimió los anuncios de entrada y salida. El servidor cargó cuatro módulos nativos sin `libjvm` ni `libjli`. Las mismas comprobaciones pasaron en otro mundo de prueba con los cuatro módulos reutilizados desde caché y `PATH` vacío en el servidor.

### Tres mods Fabric y un plugin Bukkit en Pumpkin

El mismo servidor admite `--clumps` para instalar el adaptador de Clumps 26.3.2. El parche aporta los puntos de extensión de orbes al borrador de registros dinámicos y conserva la ruta de movimiento de esa revisión. El adaptador, los bloques de prueba y el cargador AOT siguen en el workspace independiente. [Parche aislado](experiments/clumps-registry-draft.patch)

Un cliente Fabric 26.3 con los tres JAR originales entró al mundo de Pumpkin y recogió arroz de la olla. Un generador entregó energía al depósito. Dos orbes invocados con valores 3 y 7 se fusionaron en uno con `Value: 10s` y `clumpedMap: {3: 1, 7: 1}`. Al recogerlo, el jugador pasó de 0 XP a nivel 1 con 3 puntos y el orbe desapareció. HNoJoinMessage suprimió los anuncios de entrada y salida en esa sesión. El ensayo inicial cargó cinco ELF sin `libjvm` ni `libjli` y repitió las cuatro acciones con la caché caliente y `PATH` vacío. Con la red de estaño, el perfil carga un sexto ELF.

Repite la prueba con el binario del [ensayo de la olla](#tick-y-reinicio-en-un-mundo-de-pumpkin) desde un directorio de trabajo nuevo. El cliente lleva los tres mods y Fabric API de la [referencia 26.3](REFERENCE.md#tres-mods-en-una-instancia-fabric-263). Conéctalo a `127.0.0.1:25593` y sigue los pasos anteriores para abrir la olla y consultar la energía.

```bash
"$trial/target/debug/cooking-pot-world-test" "$jar" \
  --generator "$tech_reborn_jar" --bukkit "$hnojoinmessage_jar" \
  --clumps "$clumps_jar" --serve 25593
```

Después de recoger el arroz en `1 150 1`, ejecuta en la consola los siguientes comandos. Espera a ver las dos entradas del mapa antes de mover al jugador a `3.5 150.2 4.5` para recoger el orbe.

```text
summon minecraft:experience_orb 3.5 150.2 4.5 {Value:3s,Tags:["compat_orb"],NoGravity:1b}
summon minecraft:experience_orb 3.5 150.2 4.5 {Value:7s,Tags:["compat_orb"],NoGravity:1b}
data get entity @e[type=minecraft:experience_orb,tag=compat_orb,limit=1] clumpedMap
```

El [lanzador del ensayo](../../README.md#ensayo-nativo-con-tres-mods-y-un-plugin) descarga y verifica los cuatro JAR por SHA-256. Repetir la preparación verifica los archivos existentes y el arranque rechaza un JAR alterado. Este ensayo usa `run-content-aot … --demo` para colocar las máquinas de prueba. Con `run-content-aot … --reload`, Pumpkin abrió la misma demostración y reutilizó los seis ELF sin enlazador ni JVM. Conservó el orbe fusionado de prueba, la experiencia del jugador, el inventario de la olla tras retirar el arroz y la energía acumulada en las unidades de baja tensión.

### Arranque de un mundo de juego

`run-content-aot` crea o reabre el mundo de juego con la ruta, la semilla inicial y las dimensiones de `pumpkin.toml`. Usa Anvil para conservar los identificadores y propiedades de los bloques admitidos. El arranque comprueba que otro host de contenido no tiene abierto el mismo mundo y rechaza regiones de otro formato, guardados sin `level.dat` y mundos externos al perfil. `stop`, SIGINT y SIGTERM ejecutan el guardado de Pumpkin. El checkout aislado incorpora la corrección upstream que permite finalizar el guardado aunque la entrada de consola siga abierta. [Parche de consola](experiments/piped-console-shutdown.patch)

Se creó `partida` con las tres dimensiones y se colocó una olla de Farmer’s Delight mediante la consola. Con cuatro mods y dos plugins, el cliente Fabric comprobó los permisos de CommandBlocker y guardó un hogar con Teleport Commands. Tras SIGTERM con la entrada de consola abierta, el mismo comando de arranque recuperó la olla y el hogar y reutilizó los 11 módulos nativos. Los dos procesos servidor funcionaron sin JVM.

`--listen <IP>` habilita conexiones directas autenticadas para Java en una dirección IPv4 o IPv6 elegida. Pumpkin exige cifrado y valida la sesión con su servicio de autenticación. El host desactiva los perfiles reenviados por proxy en este modo. Los ensayos locales conservan su configuración en loopback.

La prueba de protocolo 26.3 usó la IPv4 de una interfaz de red y la dirección IPv6 `::1`. Con un servicio de sesiones local de prueba, ambos listeners rechazaron una sesión sin verificar y aceptaron una sesión autorizada después del intercambio cifrado. El servidor devolvió el UUID del servicio y arrancó con los 11 módulos nativos del perfil completo, sin JVM.

### Selección de extensiones por instancia

El arranque de juego activa los JAR admitidos que encuentra en `mods/` y `plugins/`. El inventario valida las dependencias de esa selección. `prepare-content-client <directorio-cliente> --instance <instancia>` copia los JAR de contenido de esa instancia y añade Fabric API. Reutiliza la copia verificada de Fabric API de la instancia cuando está disponible. Al reutilizar un directorio de juego, el lanzador comprueba si contiene JAR fuera de la selección y muestra la ruta del sobrante antes de copiar. Cuando se carga Farmer’s Delight o Tech Reborn, el host anuncia el registro Fabric y asigna IDs consecutivos a los componentes presentes. El códec Java usa la misma asignación y el guardado conserva los nombres de los componentes. [Parche del checkout aislado](experiments/fabric-component-wire-ids.patch)

El marcador `.pumpkin-hybrid-fabric-26.3` del mundo guarda los mods que pueden haber escrito bloques, ítems u orbes. Los guardados con el marcador vacío se consideran parte del perfil completo de contenido. Los dos modos de demostración conservan su selección histórica. En una copia del mundo con solo Teleport Commands y CommandBlocker, se añadió Farmer’s Delight y se cargaron seis módulos. Tras retirar su JAR, el host identificó el requisito antes de abrir el mundo. Los SHA-256 de todos los archivos del guardado coincidieron antes y después del rechazo.

Con solo Teleport Commands y CommandBlocker, un cliente Fabric verificó el bloqueo de comandos, el permiso de operador y la persistencia del hogar con cinco módulos. Con el perfil completo, el cliente verificó esas acciones y la recarga de la olla con once módulos. Se repitieron los arranques con caché caliente, `PATH` vacío y sin JVM en el proceso servidor. Una instancia vacía arrancó dos veces con `PATH` vacío y sin crear `.aot-cache/`.

La preparación del cliente del perfil completo copió cuatro JAR con `PATH` vacío, incluidos Fabric API y Farmer’s Delight renombrados en el servidor. Las copias coincidieron byte por byte con los originales. Con ese cliente se verificaron los permisos de CommandBlocker y la recuperación de la olla y del hogar tras reiniciar. En el perfil reducido, el lanzador identificó el JAR de Tech Reborn sobrante y conservó los archivos del cliente.

Una instancia con solo Farmer’s Delight partió de un guardado de prueba con una olla preparada. El cliente Fabric rompió la olla en supervivencia, recibió siete puntos de experiencia y recolocó la olla con el estofado y el cuenco. El host recuperó esos datos con un solo ELF en caché y `PATH` vacío. Con solo Tech Reborn, el cliente Fabric entró al mundo, Pumpkin colocó un generador y lo recuperó al reiniciar con tres ELF reutilizados. Los dos perfiles se ejecutaron sin JVM en el servidor.


### Clumps NeoForge con plugins Bukkit

El instalador verifica los JAR originales del [perfil NeoForge 26.3](../../neoforge-artifacts.lock). El traductor lee `META-INF/neoforge.mods.toml`, comprueba JavaFML y las dependencias del perfil y resuelve desde el TOML la configuración de Mixins. La configuración, los dos destinos de orbes y los proveedores de la variante NeoForge se validan antes de publicar el ELF. El compilador de fusión, reducción y Mending es compartido con Fabric. El host ejecuta el perfil limitado a Clumps con los dos plugins Bukkit admitidos.

NeoForge 26.3.0.113 sobre Java 25 sirvió de referencia. Con dos orbes de 3 y 7 XP aparecieron un solo orbe de valor 10 y el mapa `{3: 1, 7: 1}`. La referencia recuperó ese orbe después de reiniciar y un cliente Minecraft 26.3 recogió los 10 XP. El perfil nativo cubre el comportamiento observado para estos binarios. Quedan la API de eventos entre mods NeoForge, los cambios del multiplicador de Mending por otros mods y el cargador general.


En Pumpkin, un cliente estándar Minecraft 26.3 entró en un mundo nuevo con Clumps NeoForge, HNoJoinMessage y CommandBlocker. El host cargó tres ELF y reprodujo el mapa y el valor de la referencia. Tras reiniciar con `PATH` vacío, los tres módulos conservaron su identidad en caché y el jugador recogió los 10 XP del orbe recuperado. Los procesos de Pumpkin funcionaron sin JVM. Una sesión adicional con un cliente instrumentado confirmó que seguían guardados los 10 XP y que CommandBlocker denegaba `/msg` en la misma instancia.


### Comandos Fabric reconocidos por bytecode

El lanzador descubre los puntos de entrada de un JAR Fabric de servidor a partir de `fabric.mod.json` y valida sus dependencias. El compilador sigue la llamada a `CommandRegistrationCallback.EVENT.register`, resuelve las referencias de `LambdaMetafactory` y lee el comando Brigadier y su callback. Admite registros de comandos literales en las clases de entrada de `main` y `server`. Cada ruta puede declarar hasta 16 argumentos enteros con límites validados, niveles de permiso de Minecraft y un callback estático sin capturas.

Cranelift emite el callback y sus datos en un ELF. El callback puede traducir expresiones lineales que usan locales, constantes, sumas, restas, multiplicaciones, negación y operaciones bit a bit de enteros de 32 bits. El host usa su resultado entero y envía al emisor un mensaje literal o un texto con un entero interpolado. La CI compila las clases de prueba contra Minecraft Java 26.3, Fabric Loader 0.20.1 y Fabric API 0.166.2+26.3. Comprueba el descubrimiento con nombres de archivo distintos, el retorno y la caché. Las variantes con una llamada adicional a `System.out.println` o con una lectura de un argumento que el comando no declaró se rechazan durante el análisis del bytecode. [Generador de pruebas](../../tests/fixtures/fabric_commands.py) · [Compilador](../../src/aot/fabric_command.rs)

Fabric sobre Java 25 devolvió `Coordinates-ready` y 7 para `/atlasnote`, y `Summit-online` y 2 para `/summitnote`. Los ELF devolvieron los mismos pares en la prueba del compilador. En una partida Pumpkin 26.3, un cliente instrumentado para enviar ambos comandos recibió los mismos mensajes sin permisos de operador. FreshGreeting envió el saludo y la despedida durante la misma sesión. El segundo arranque reutilizó los tres módulos. La consola probó ambos comandos con la caché caliente y `PATH` vacío. El proceso servidor no cargó `libjvm` ni `libjli`.

Otro JAR de prueba registró `/scalevalue <amount>` con límite superior 40. El módulo nativo y la referencia Fabric sobre Java 25 evaluaron `amount * 3 + 2` con desbordamiento de 32 bits. Para `-2147483648`, `-8`, `0` y `40`, los retornos fueron `-2147483646`, `-22`, `2` y `122`. Un cliente Minecraft 26.3 instrumentado comprobó en Pumpkin el texto de los dos extremos y el rechazo de `41`, junto con `/atlasnote` y los avisos Bukkit de FreshGreeting. La prueba se repitió reabriendo el mismo guardado y reutilizando los tres ELF. El proceso servidor no cargó JVM.

El perfil de escritura valida la secuencia `getLevel().setBlockAndUpdate(new BlockPos(…), Blocks.…defaultBlockState()) ? 1 : 0`. El ELF calcula las coordenadas con los enteros de Java. Pumpkin resuelve el bloque vanilla al activar el mod y usa la dimensión del emisor, comprueba el límite de construcción y escribe en el chunk cargado. El motor marca el chunk para guardarlo y notifica a vecinos y clientes. Si no hay un cambio aplicable, el comando devuelve 0. El compilador rechaza la variante de prueba que sustituye la llamada por `setBlock` con otras banderas.

El JAR de prueba de `/paintblock <height>` usa `LEVEL_GAMEMASTERS` y acepta alturas de 140 a 155. Fabric sobre Java 25 devolvió 1 al colocar oro en `(8, 150, 8)` y 0 al repetir la colocación. En Pumpkin 26.3, un cliente instrumentado recibió una denegación y conservó aire sin permiso de operador. Con el permiso concedido, el servidor rechazó 156 y el cliente recibió el oro para 150. Tras reiniciar, el cliente volvió a recibir el bloque guardado. FreshGreeting y `/atlasnote` funcionaron en la misma partida. Se reutilizaron los tres ELF y el servidor no cargó JVM.

El perfil de consulta verifica `getBlockState(new BlockPos(…)).is(Blocks.…)` y el salto condicional. El ELF calcula primero la posición. Pumpkin lee el estado del chunk cargado de la dimensión del emisor y compara la identidad del bloque. El ELF usa ese resultado para ejecutar la rama correspondiente y devolver su mensaje y entero. Cuando la posición queda fuera del mundo cargado, el host devuelve 0 sin ejecutar ninguna rama. La variante de prueba con `isAir()` obtiene un diagnóstico.

El JAR de prueba de `/checkgold <height>` devolvió `Gold-absent` y −2 al consultar aire, y `Gold-present` y 4 tras colocar oro con `/paintblock 150` en Fabric sobre Java 25. La prueba del ELF verificó los mismos retornos para ambas ramas. En Pumpkin 26.3, el cliente recibió `Gold-absent` antes de la escritura y después de una escritura denegada. Recibió `Gold-present` tras una escritura autorizada. La altura 151 siguió dando `Gold-absent` y la altura 156 se rechazó. Tras reabrir el mundo, el cliente recibió el bloque guardado y el comando volvió a detectar el oro. FreshGreeting siguió activo, se reutilizaron los tres ELF y el servidor funcionó sin JVM.

La sustitución condicional combina `getBlockState(...).is(Blocks.…)` y `setBlockAndUpdate` en un callback. El compilador comprueba los saltos y que ambas llamadas usen los mismos locales para el nivel y la posición. El ELF calcula la posición a partir del argumento. El host usa los dos tipos de bloque que identificó el compilador para comprobar el estado y escribir atómicamente mediante `set_block_state_if`. Devuelve 1 si hubo un cambio y 0 si la condición no se cumple o el chunk no está disponible. La CI verifica que una variante que intenta escribir en `pos.above()` se rechaza.

El JAR de prueba de `/gildstone <height>` solo convierte piedra en oro. Fabric sobre Java 25 devolvió 1 para la primera sustitución y 0 al repetirla o al consultar tierra o aire. En Pumpkin 26.3, un cliente instrumentado comprobó que un intento sin permiso de operador dejó la piedra intacta. El comando autorizado colocó el oro y el cliente recibió el cambio. Repetirlo conservó el oro, la tierra y el aire en sus posiciones. La altura 156 se rechazó. Tras reabrir el mismo mundo, `/checkgold` volvió a detectar el oro y la tierra seguía intacta. FreshGreeting funcionó durante la partida, los tres ELF se reutilizaron y el proceso servidor no cargó JVM.

El JAR de prueba de `/gildcolumn <height> <column>` declara la altura primero y el callback lee la columna primero. Fabric 26.3 sobre Java 25 y Pumpkin 26.3 con un cliente instrumentado convirtieron piedra en oro en `(8, 150, 8)` y `(10, 153, 8)`, y conservaron la tierra en `(10, 150, 8)`. En Pumpkin se comprobó el rechazo sin permiso de operador, con cualquiera de los dos valores fuera de rango o con un argumento ausente. FreshGreeting siguió activo en la misma instancia. Al reabrir el mundo se recuperaron los tres bloques y se reutilizaron los tres módulos ELF. El proceso servidor funcionó sin JVM en ambos arranques.

### Varios comandos en un JAR Fabric

El lector sigue los registros sucesivos de `CommandRegistrationCallback` y cada llamada a `CommandDispatcher.register` dentro de sus callbacks. Verifica los nombres, permisos y cuerpos antes de compilar. Cada JAR produce un ELF con una función exportada por nodo ejecutable. El host prepara todos los nodos y publica el árbol de Brigadier de una vez. Al descargar el mod, Pumpkin desactiva todos los comandos de su origen.

El generador de fixtures construye un JAR con dos registros de evento y tres comandos. Fabric 26.3 y Pumpkin devolvieron 11, −2147483648 y 1, y colocaron esmeralda en `(8, 151, 8)`. Ambos recuperaron el bloque y volvieron a ejecutar los tres comandos tras reiniciar. Pumpkin reutilizó un ELF por cada extensión con bytecode de la prueba, con `PATH` vacío y sin JVM. La instancia incluía el JAR de prueba y los JAR publicados de Simple Playtime Command y Amplified Nether, junto con FreshGreeting. Tras descargar el JAR de prueba, los tres comandos quedaron inactivos y `/playtime` siguió registrado. [Generador de fixtures](../../tests/fixtures/fabric_commands.py)

Un cliente Fabric recibió el saludo de FreshGreeting y las respuestas de `/bundleping` y `/playtime`. El comando de escritura dejó intacto el aire en `(8, 150, 8)` antes de conceder al jugador permiso de operador. Con ese permiso, el mismo comando colocó esmeralda. FreshGreeting registró la despedida.

El compilador rechaza nombres duplicados dentro del JAR y efectos fuera de los registros. El lanzador detecta duplicados entre JAR antes de compilar. El host rechazó un JAR de prueba que intentaba registrar `/help` como segundo comando en el mismo grupo.

### Árboles de comandos Fabric

El lector sigue las construcciones `literal` y `argument`, las uniones `then` y los callbacks `executes`. Cada callback recibe únicamente los argumentos declarados en su ruta. Pumpkin registra un árbol por raíz y aplica el requisito `requires` al nodo que lo declara. Todo el JAR comparte un ELF y se descarga como unidad.

El JAR de prueba `command_tree` registró una raíz ejecutable y tres ramas. Fabric 26.3 sobre Java 25 y Pumpkin devolvieron 17 para la raíz, 4 para `info`, −2 para `calc -2`, −17 para `calc -2 3` y 1 para `place 151`. Ambos rechazaron un valor fuera de rango y recuperaron la esmeralda en `(8, 151, 8)` al reabrir el mundo. En Pumpkin, el arranque en caliente reutilizó el ELF con `PATH` vacío y sin `libjvm` ni `libjli` en el proceso. Descargar el mod retiró todas sus rutas.

Un cliente Fabric 26.3 ejecutó `info` y `calc -2 3` sin permisos de operador. La rama `place` dejó el bloque intacto antes de conceder esos permisos y colocó la esmeralda al repetirla. En la misma sesión, Amplified Nether y Simple Playtime Command se cargaron desde sus JAR publicados y FreshGreeting emitió sus saludos de entrada y salida.

La prueba del compilador cubre ramas y callbacks duplicados, ramas sin callback, acceso a argumentos de otra ruta y más de un argumento hermano. El perfil cuenta cada raíz una sola vez y rechaza colisiones entre JAR. El contrato actual admite un argumento hijo por nodo, literales hermanos y los niveles de permiso de Minecraft. La prioridad entre argumentos hermanos y otros tipos de argumentos quedan pendientes.

### Varios puntos de entrada Fabric

El lector verifica los inicializadores de `main` y `server` en el orden de Fabric Loader. Admite hasta 32 clases de servidor y comprueba la interfaz de cada una. Los puntos de entrada `client` y los Mixins declarados explícitamente para ese lado quedan fuera del arranque dedicado. Cada callback válido se traduce a una función del mismo ELF del JAR. El lanzador rechaza fases personalizadas, Mixins activos en servidor y comandos duplicados entre clases antes de instalar el módulo.

El JAR de prueba declaró dos inicializadores comunes, uno dedicado y uno de cliente. Fabric 26.3 y Pumpkin devolvieron 21, 22 y 23 para `/commonentry`, `/extraentry` y `/dedicatedentry`, antes y después de reiniciar. El inicializador de cliente emitía un mensaje que no apareció en los registros de ninguno de los servidores. En Pumpkin, descargar el JAR retiró los tres comandos y dejó activo `/playtime`. El servidor reutilizó un ELF por extensión con bytecode, con `PATH` vacío y sin JVM. En esa instancia se cargaron Amplified Nether, Simple Playtime Command y FreshGreeting junto al JAR de prueba.

Tras reabrir el mundo de Pumpkin, un cliente Fabric ejecutó los tres comandos y `/playtime`, y FreshGreeting emitió el saludo y la despedida.

### Callbacks Fabric ligados a una instancia

El compilador reconoce el receptor de una referencia de método en el registro de Brigadier y en `executes`. Verifica el bootstrap de `LambdaMetafactory`, la clase y la firma de destino. El registro solo puede capturar la instancia validada del inicializador. Para compilar el callback, conserva los offsets de las instrucciones y ajusta los locales para que el contexto ocupe la primera posición del modelo existente. Si el callback usa el receptor, informa del método y del offset antes de publicar un ELF.

El JAR de prueba registra `/boundvalue` con referencias `this::register` y `this::run`. En Fabric 26.3 y Pumpkin, un cliente recibió `Bound=-12` y `Bound=36` para `-6` y `18`. Los retornos fueron `-2` y `22` en frío y tras reabrir. Pumpkin coexistió con SimpleJoinMessages y reutilizó ambos módulos nativos con `PATH` vacío y sin JVM. Una variante cuyo callback llama a un método del receptor se rechazó sin generar caché. [Generación de los JAR de prueba](../../tests/fixtures/fabric_commands.py)

### Registro de comandos Fabric mediante métodos auxiliares

El compilador sigue llamadas estáticas `()V` desde los inicializadores y resuelve las clases en el mismo JAR. Desde el callback de registro también sigue llamadas que reenvían el dispatcher original. Pueden reenviar además el contexto de construcción y el entorno en su orden original. Las llamadas de instancia requieren el receptor del inicializador y un método de su misma clase. Las llamadas entre clases requieren un método estático público y las clases auxiliares deben carecer de `<clinit>`. El análisis admite 64 invocaciones por JAR contando los puntos de entrada y los callbacks de registro. Las pruebas cubren el rechazo de recursión, otro dispatcher, efectos fuera del registro y clases ausentes.

Un JAR generado con `tests/fixtures/fabric_commands.py` delegó el registro a tres métodos estáticos en dos paquetes. `/delegatedinfo` devolvió 29 y mostró `Helper ready` en Fabric 26.3 y Pumpkin antes y después de reiniciar. Un cliente Fabric ejecutó el comando y `/playtime` en la instancia con Amplified Nether y FreshGreeting. El servidor nativo reutilizó los ELF con `PATH` vacío y sin `libjvm` ni `libjli`. Descargar el JAR de prueba retiró `/delegatedinfo` y conservó `/playtime`.

Otro JAR de prueba reenvió el dispatcher a un método de instancia y a uno estático de otra clase. En Fabric 26.3 y Pumpkin, el cliente recibió `Forwarded` de `/forwardinfo` y los mensajes `Bound=-12` y `Bound=36` de `/boundvalue`. Los retornos coincidieron en 7, -2 y 22. Al reiniciar, Pumpkin reutilizó el ELF de los comandos y el de SimpleJoinMessages con `PATH` vacío y sin JVM. [Generación de los JAR de prueba](../../tests/fixtures/fabric_commands.py)

### Permisos por lista de operadores en comandos Fabric

El compilador verifica el predicado Brigadier que consulta `PlayerList.isOp` y devuelve una constante cuando el origen carece de jugador. El host consulta la lista de operadores por UUID. El parche de `/op` y `/deop` libera el bloqueo de la lista antes de regenerar el árbol de comandos, cuyos predicados vuelven a consultar la lista.

Un cliente Fabric 26.3 recibió el mismo árbol en Fabric y Pumpkin con operadores de nivel 1. `/operatoronly` permaneció oculto y el servidor rechazó su ejecución directa hasta conceder `/op`. El permiso se conservó tras reiniciar y `/deop` retiró el comando del cliente y volvió a denegar la ejecución. La consola obtuvo 11 en ambos arranques. Pumpkin ejecutó el JAR de prueba junto a SimpleJoinMessages y reutilizó ambos ELF con `PATH` vacío y sin JVM. [Generación de los JAR de prueba](../../tests/fixtures/fabric_commands.py)

Con `/execute as` desde la consola, Brigadier evalúa el permiso sobre el origen inicial. El callback usa la entidad seleccionada para entregar `sendSystemMessage`. En ambos servidores, el comando devolvió 11 y el jugador seleccionado recibió el mensaje.

### Comandos de vuelo desde un JAR Fabric

Saro’s Easy Fly 1.0.2 se descubre desde `mods/` por su descriptor y bytecode. El compilador verifica el argumento de texto de Brigadier, el proveedor de nombres de jugadores en línea y las firmas de lectura y escritura de las capacidades de vuelo. Un ELF ejecuta la transición y devuelve el resultado de ambos comandos. Pumpkin resuelve al jugador seleccionado, actualiza sus capacidades y envía el paquete al cliente. Los mensajes se extraen del bytecode. Cambiar la plantilla del JAR cambió el texto producido y generó otro módulo. Un cambio al campo de capacidades se rechazó antes de publicar el ELF. [JAR publicado y SHA-256](../../fabric-command-artifacts.lock)

Se compararon dos clientes en Fabric 26.3 y Pumpkin. En Pumpkin se renombró el JAR original antes de copiarlo a `mods/`. El comando se ocultó para el jugador sin permisos, mostró la sugerencia `Peer_Flyer` al escribir `fly fly`, activó el vuelo propio, interrumpió el vuelo activo y aceptó un nombre entre comillas con mayúsculas distintas. Un nombre ausente devolvió 0 y el mensaje del JAR. SimpleJoinMessages se ejecutó junto al mod en Pumpkin sin JVM.

Tras reiniciar con el mismo mundo, ambos servidores restablecieron las capacidades de supervivencia del jugador que había quedado con vuelo habilitado. El operador repitió las dos rutas y `/deop` retiró el comando del cliente. Pumpkin reutilizó los dos ELF con `PATH` vacío y sin JVM. El [parche de carga de capacidades](experiments/java-player-abilities-load.patch) aplica el modo de juego tras leer el NBT en la copia aislada del motor.

### Comandos y generación en un mismo JAR Fabric

El inventario comprueba los recursos de datos y el bytecode del mismo JAR, resuelve sus dependencias una vez y entrega ambas capacidades al host. El host instala la generación al abrir el mundo y enlaza el comando con su módulo nativo. Se mantienen los diagnósticos de comandos duplicados entre JAR y de recursos activos fuera del contrato.

Un único JAR de prueba registró `/commonentry` y declaró una dimensión plana. Fabric 26.3 y Pumpkin seleccionaron la capa de amatista del overlay aplicable a 26.3. El comando devolvió 21 antes y después de reiniciar, y ambos servidores recuperaron la esmeralda guardada en `split:cavern`. En Pumpkin se cargaron también los JAR publicados de Amplified Nether y SimpleJoinMessages. El reinicio reutilizó los módulos del comando y del plugin con `PATH` vacío y sin JVM. Un cliente Fabric recibió el tipo de dimensión y vio la esmeralda y la capa de amatista en el mundo reabierto.

### Simple Playtime Command desde el JAR publicado

El compilador reconoce la lectura de una estadística personalizada del jugador a partir de las referencias JVM de la clase. Valida las firmas, los locales, la pila, los divisores y el cierre que genera la respuesta de Brigadier. Cranelift compila la aritmética `long` en un ELF. Pumpkin aporta el valor de su registro de estadísticas y aplica el formato decimal con relleno y las reglas de respuesta al emisor. El comando se descubre por descriptor y bytecode. [JAR publicado y SHA-256](../../fabric-command-artifacts.lock)

La prueba con Simple Playtime Command 1.1.0+mc26.3 comprobó los límites de minuto y hora, valores enteros extremos y la reutilización de caché. También cambió el divisor de horas en una copia del JAR y comprobó que el nuevo ELF cambió la respuesta. Un divisor cero se rechazó con el offset del bytecode.

Fabric 26.3 y Pumpkin ejecutaron el comando desde un cliente real y mediante `execute as`. Consultar desde la consola sin jugador devolvió el error de Minecraft. Ambos mostraron `00:00`, avanzaron a `00:01` y conservaron `00:01` al reabrir el mundo. El resultado almacenado en el marcador fue 1. El host nativo cargó Amplified Nether y FreshGreeting, y se comprobó la ausencia de JVM. En el segundo arranque reutilizó los dos módulos nativos con `PATH` vacío.

### Random Items Command Forge con plugins Bukkit

`prepare-content-aot <instancia> --forge --command-blocker` instala el [JAR original fijado](../../forge-artifacts.lock) de Random Items Command 1.1 para Minecraft 26.3, HNoJoinMessage y CommandBlocker. El lanzador conserva los archivos ya verificados aunque se hayan renombrado y rechaza la mezcla de Forge con Fabric o NeoForge.

El compilador verifica el JAR y los puntos del bytecode de `RandomItemCommand.give` que definen la selección. Cranelift genera el bucle de selección, el límite por pila y `java.util.Random.nextInt`, incluida la ruta de rechazo que evita sesgar la distribución. Una prueba compara 25 pares de índice y cantidad con un oráculo Java de semilla fija. El host registra el comando con la grafía original, comprueba el nivel de operador y entrega los objetos del registro vanilla de Pumpkin. El adaptador cubre ese punto de entrada del JAR. La API general de Forge, las transformaciones de otros mods y el registro de nuevos objetos quedan pendientes.

Forge 26.3-66.1.9 sobre Java 25 ejecutó el JAR original con un cliente estándar Minecraft 26.3. `/getRandomItem 3 1` entregó tres objetos y el rechazo del argumento `28` dejó el inventario intacto. En Pumpkin, un cliente Minecraft 26.3 con Fabric e instrumentación para enviar comandos verificó las mismas acciones. CommandBlocker bloqueó el comando al jugador sin permiso de excepción. Tras concederle operador, el comando entregó los tres objetos. El segundo arranque recuperó el inventario y `/getRandomItem` sin argumentos añadió un cuarto objeto. Una sesión adicional con el cliente estándar 26.3 confirmó que podía entrar sin instalar el mod y recibir los tres objetos al ejecutar el comando desde la consola como el jugador.

Los dos arranques de Pumpkin cargaron tres ELF. La prueba consultó los mapas de memoria del servidor para confirmar la ausencia de `libjvm` y `libjli`. El reinicio con `PATH` vacío conservó el inodo, tamaño y fecha de modificación de cada módulo. `plugin unload randomitem` retiró el comando. Para volver a activarlo, reinicia la instancia con el JAR en `mods/`.

### Avisos personalizados con SimpleJoinMessages

Paper 26.3 compilación 205 ejecutó el JAR publicado de SimpleJoinMessages 1.0. El cliente recibió `[+] HybridPaperProbe` y el servidor registró `[-] HybridPaperProbe` al desconectarse. El JAR, su SHA-256 y la URL de descarga están fijados en el inventario. [Artefactos](../../content-artifacts.lock) · [SimpleJoinMessages](https://modrinth.com/plugin/simple-join-and-leave-messages)

El compilador verifica la pila de los callbacks, la identidad de `java.lang.invoke.StringConcatFactory.makeConcatWithConstants` y la correspondencia de los argumentos con la receta. Admite argumentos `String`, separadores literales y el nombre obtenido desde `Player.getName()`. Cada callback nativo compone los fragmentos del aviso. El adaptador aplica el texto con la representación de colores de Pumpkin. Una prueba verifica los dos avisos, sus códigos de color y nombres ASCII y Unicode, y rechaza un bootstrap distinto con el offset de bytecode antes de publicar el módulo.

En dos instancias de Pumpkin 26.3, una con Clumps Fabric y otra con Clumps NeoForge, el lanzador descubrió el plugin de anuncios aunque el JAR se había renombrado. Un cliente estándar recibió el aviso de entrada y el servidor registró el de salida. Cada instancia fusionó un orbe de 3 XP y otro de 7 XP. Después del reinicio, un jugador con otro nombre recibió los avisos correspondientes y Pumpkin recuperó el orbe de 10 XP. Ambos perfiles reutilizaron los dos ELF con `PATH` vacío y sin JVM en el proceso servidor.

### Reemplazo de generación vanilla desde JARs Fabric

El lanzador descubre JAR Fabric con reemplazos en `data/minecraft/worldgen/placed_feature/` y resuelve sus dependencias declaradas. El host instala las sustituciones en el registro que consulta el generador de Pumpkin. Cada una referencia un elemento vanilla implementado por el motor y conserva el orden de hasta 16 modificadores de colocación.

El contrato inicial admitía `minecraft:count` con enteros constantes, `minecraft:in_square`, `minecraft:rarity_filter`, `minecraft:height_range` con distribución uniforme o trapezoidal y `minecraft:biome`. Las alturas aceptan anclas absolutas y desplazamientos de −128 a 127 desde el fondo o el techo. Las referencias a las configuraciones vanilla especiales de `sculk_patch`, las claves sustituidas por más de un JAR y los recursos fuera del contrato se rechazan al preparar el arranque. Los bloques ya guardados se conservan al cambiar la selección de JAR según las reglas de compatibilidad del mundo. [Configuración](../../README.md#cambios-en-la-generación-del-mundo) · [Parche del host](experiments/placed-feature-overrides.patch) · [Decoraciones de sculk](#sculk-y-crecimiento-en-caras-en-jars-fabric)

No Surface Lava 1.2 declara `minecraft:lake_lava_surface` y `minecraft:spring_lava` con cantidad cero. El artefacto publicado se usa como prueba de CI y se descubre aunque se copie como `mods/custom-terrain.jar`. El adaptador obtiene las claves y los valores de los JSON del JAR. [Artefacto](../../worldgen-artifacts.lock) · [Versión publicada](https://modrinth.com/datapack/nosurfacelava/version/rqqF4EvV)

Se crearon mundos con semilla 881 en Fabric Loader 0.20.1 sobre Java 25 y Pumpkin 26.3, con y sin el JAR. Al leer Anvil en los chunks X=64–71 y Z=0–7, coincidieron las 2.128 posiciones de lava de los dos controles y las 2.127 de los dos mundos con el mod. En ambos servidores desapareció el bloque de lava de `(1099, -53, 5)`. En la partida de Pumpkin, un cliente Java estándar recibió el saludo de FreshGreeting y la consola registró la despedida. Al reabrir el mundo se conservaron las 2.127 posiciones y se reutilizó el mismo ELF del plugin. Se comprobó la ausencia de `libjvm` y `libjli` en ambos arranques de Pumpkin.

Dos JAR de prueba con nombres de archivo distintos modificaron otros elementos de colocación. El primero sustituyó `ore_diamond` por `ore_diamond_large` con 32 intentos, dispersión horizontal, rareza 2, altura uniforme entre 10 bloques por encima del fondo y Y=−37, y filtro de bioma. El segundo mantuvo el elemento `ore_gold` con 48 intentos, dispersión horizontal, rareza 1, altura trapezoidal entre Y=22 e Y=46, y filtro de bioma.

Con la semilla 881 se compararon los mismos 64 chunks del Overworld y se incluyeron las variantes de mena en pizarra profunda. Respecto a sus propios controles, Pumpkin agregó 10.913 posiciones de diamante y 15.976 de oro. Las dos ejecuciones con los JAR compartieron 9.484 posiciones nuevas de diamante y 15.950 de oro. Los controles ya presentaban diferencias de ubicación y la comparación con los JAR también dio paridad parcial.

Un cliente Minecraft 26.3 estándar entró al mundo modificado de Pumpkin, recorrió la zona de prueba y recibió el saludo de FreshGreeting. La consola registró la despedida. Tras reabrir el guardado con `PATH` vacío, las posiciones de oro y diamante de los 64 chunks se conservaron y se reutilizó el ELF del plugin. Se comprobó la ausencia de `libjvm` y `libjli` en ambos arranques nativos.

### Dimensiones planas desde JARs Fabric

El lanzador descubre `data/<namespace>/dimension/<nombre>.json` y `data/<namespace>/dimension_type/<tipo>.json` en los JAR Fabric de datos de `mods/`. Cada dimensión referencia un tipo vanilla o uno declarado en cualquier JAR de datos instalado. El perfil admite `minecraft:flat` con capas de bloques vanilla y un bioma vanilla, lista vacía de estructuras y generación de lagos y decoraciones desactivada. El tipo usa alturas alineadas a secciones de 16 bloques, iluminación de aparición constante y un máximo de 384 bloques de altura. Los conflictos de claves y los recursos fuera de este perfil producen un diagnóstico. [Preparación](../../README.md#cambios-en-la-generación-del-mundo)

El host reutiliza el registro y el generador plano de Pumpkin y envía los tipos al cliente durante la configuración Java. Guarda la huella de cada definición por clave de dimensión. Si falta una definición o cambian sus datos, rechaza la reapertura antes de cargar el mundo. Renombrar el JAR conserva la huella. [Host](../../tests/experiments/cooking-pot-world/src/dimensions.rs)

Dos JAR de prueba independientes añadieron `garnet:field` y `sapphire:field` con sus propios tipos. Fabric Loader 0.20.1 sobre Java 25 y Pumpkin 26.3 generaron las mismas capas comprobadas. Garnet tenía roca madre desde Y=-64, terracota roja y arenisca. Sapphire tenía roca madre desde Y=0, bloques de lapislázuli y diorita pulida. Un cliente estándar de Minecraft 26.3 recorrió ambos mundos en Pumpkin con el plugin Bukkit FreshGreeting activo. Al reiniciar recuperó su ubicación en Sapphire y verificó los bloques de oro guardados en ambos mundos. Pumpkin reutilizó el mismo módulo nativo del plugin y el proceso servidor carecía de JVM en ambos arranques.

En dos copias del guardado, quitar el JAR de Garnet o cambiar una capa provocó el rechazo al arrancar. Los SHA-256 de los 40 archivos del mundo permanecieron iguales en ambos casos.

### Dimensiones con un tipo vanilla compartido

Una dimensión nueva declarada en el JAR puede referenciar un tipo vanilla que ya existe en el registro de Java. La instancia conserva un identificador interno y una ruta de guardado distintos para cada mundo. Los paquetes de entrada y de cambio de mundo usan el ID del tipo de Java. Las definiciones se descubren por contenido, incluso si cambia el nombre del JAR. [Parche del host aislado](experiments/fabric-shared-dimension-types.patch)

La prueba empaquetó el archivo original `data/desertdimension/dimension/overworld.json` de Desert Dimension con una segunda dimensión plana, `worlds:stone`. Ambas usaron `minecraft:overworld`, una con el generador de ruido y el bioma de desierto originales y la otra con una capa de piedra. Un cliente Fabric 26.3 recibió los dos nombres con el tipo 0, rango de Y=-64 a Y=319 y cuatro entradas en el registro de tipos. Fabric y Pumpkin devolvieron roca madre y piedra en la capa inferior y conservaron bloques distintos en las mismas coordenadas al reabrir. En ambos casos el jugador volvió a entrar en `worlds:stone`. Pumpkin ejecutó SimpleJoinMessages y reutilizó su módulo nativo al reiniciar con `PATH` vacío y sin JVM.

El JAR publicado de Desert Dimension 0.0.2 arrancó en Fabric 26.3 con WorldPortal 0.0.13 y DimensionFixer 0.0.11. Se generó `desertdimension:overworld` y se comprobó su roca madre en Y=-64. Queda ejecutar el JAR completo, sus portales y sus dependencias Java en Pumpkin. [JARs publicados y SHA-256](../../worldgen-artifacts.lock)

### Dimensiones con un tipo personalizado compartido

Varias dimensiones pueden referenciar un único `dimension_type` personalizado, incluso desde otros JAR instalados en `mods/`. El host asigna un ID interno a cada mundo, publica el tipo una vez en el registro Java y guarda huellas separadas que incluyen el tipo y el generador de cada dimensión. El inventario de la instancia verifica que cada tipo tenga una sola declaración y que se resuelvan todas las referencias. [Lector de datos Fabric](../../src/worldgen/fabric.rs) · [Host](../../tests/experiments/cooking-pot-world/src/dimensions.rs)

Un JAR de prueba añadió `worlds:north` y `worlds:shared`, con capas de piedra y granito respectivamente. Fabric Loader 0.20.1 y Pumpkin 26.3 anunciaron cinco tipos al cliente, con una única entrada para `worlds:shared`, de Y=0 a Y=127. Su ID de red fue 2 en Fabric y 4 en Pumpkin. En ambos motores, cada mundo conservó un bloque distinto en las mismas coordenadas y el cliente volvió a `worlds:shared` tras reiniciar. Pumpkin reutilizó el módulo nativo de SimpleJoinMessages con `PATH` vacío y sin JVM. En una copia del guardado, cambiar la altura a 144 bloqueó la apertura y conservó los SHA-256 de los 42 archivos del mundo.

Al repartir los mismos recursos entre tres JAR, cada mundo declaró una dependencia Fabric del JAR del tipo. Ambos motores volvieron a enviar una sola entrada y conservaron las capas y los bloques al reiniciar. Pumpkin también abrió el guardado del ensayo de un solo JAR con los tres archivos separados y recuperó ambos bloques. Con el proveedor ausente, el lanzamiento identificó el tipo que faltaba y dejó intactos los 42 archivos del guardado. El perfil aún requiere que al menos una dimensión instalada use cada tipo personalizado.

### Dimensiones por ruido desde JARs Fabric

El lector de dimensiones admite `minecraft:noise` cuando `settings` referencia un ajuste de ruido incorporado en Pumpkin. Se admiten `minecraft:overworld`, `minecraft:amplified`, `minecraft:large_biomes`, `minecraft:nether` y `minecraft:end`. `biome_source` puede elegir un bioma vanilla fijo, la fuente de biomas del End o uno de los presets `multi_noise` de Overworld y Nether.

El tipo de dimensión debe contener todo el rango vertical del ajuste de ruido. El rango puede empezar por encima del fondo de la dimensión. Se admiten las etiquetas `infiniburn` vanilla de Overworld, Nether y End. El host rechaza ajustes no implementados, biomas fijos desconocidos y alturas incompatibles antes de abrir el mundo. La huella del guardado incluye la configuración del generador y la fuente de biomas. [Lector de datos Fabric](../../src/worldgen/fabric.rs) · [Host](../../tests/experiments/cooking-pot-world/src/dimensions.rs)

Se instalaron los mismos dos JAR de prueba en Fabric Loader 0.20.1 sobre Java 25 y en Pumpkin 26.3. El primero añadió `amethyst:ridge` con `minecraft:amplified` y bioma fijo Badlands. El segundo añadió `obsidian:islands` con `minecraft:end` y la fuente de biomas del End. Ambos se descubrieron usando nombres de archivo distintos de sus identificadores Fabric.

Con la semilla 881, los bloques de superficie, biomas y alturas observados en los archivos Anvil coincidieron en las ocho columnas comprobadas. En el orden `(8,8)`, `(42,24)`, `(80,8)` y `(110,48)`, la primera altura libre en Ridge fue 63, 90, 63 y 160. En Islands fue 61, 59 y 57, con la última columna vacía.

Un cliente estándar 26.3 visitó ambas dimensiones. Tras reiniciar Pumpkin, volvió a Islands y comprobó los bloques de oro guardados en los dos mundos. FreshGreeting saludó al jugador en ambos arranques, se reutilizó su módulo ELF y se comprobó la ausencia de JVM en el servidor. Cambiar el bioma fijo de Ridge a Plains en una copia del guardado provocó un rechazo y dejó intactos los SHA-256 de sus 40 archivos.

### Generadores de dimensiones vanilla desde JARs Fabric

El lanzador admite `data/minecraft/dimension/{overworld,the_nether,the_end}.json` cuando la definición conserva el tipo vanilla de esa dimensión. El generador puede usar el contrato plano o los ajustes de ruido y fuentes de biomas descritos arriba. Pumpkin conserva el ID, los atributos del tipo y la ruta de guardado. Aplica el generador del JAR desde el primer arranque y conserva los chunks ya guardados. Un reemplazo del Nether o del End requiere habilitar esa dimensión en `pumpkin.toml`. Dos JAR que sustituyan la misma clave provocan un rechazo. La definición se registra en la huella del mundo. [Parche del host aislado](experiments/vanilla-dimension-generators.patch)

Con la semilla 881, dos JAR de prueba aplicaron un generador plano al Overworld y cambiaron la fuente de biomas del End en Fabric Loader 0.20.1 sobre Java 25 y en Pumpkin 26.3. Los guardados Anvil coincidieron en la columna `(8,8)` de ambas dimensiones. El Overworld tenía granito debajo de la superficie de oro, con primera altura libre Y=−58 y bioma Plains. El End conservó la superficie de piedra del End con primera altura libre Y=61 y usó The Void como bioma fijo. El JAR independiente de `obsidian:islands` generó su propio terreno con el bioma The End en la misma instancia de Pumpkin.

Un cliente estándar recorrió las tres dimensiones y, tras reiniciar, recuperó los bloques de diamante colocados en cada una. FreshGreeting ejecutó sus callbacks de conexión en ambos arranques y reutilizó su módulo ELF. El servidor no cargó JVM. Retirar el JAR del End o cambiar su bioma provocó un rechazo sin alterar los archivos del mundo. Una copia del guardado del ensayo anterior con dimensiones nuevas también abrió con sus huellas originales.

### Overlays de datos en JARs Fabric

El lector selecciona los `overlays.entries` de `pack.mcmeta` para el formato de datos **121.0** de Minecraft 26.3. Usa los límites inclusivos `min_format` y `max_format` y comprueba los rangos `formats` en los JAR con compatibilidad antigua. La última capa activa prevalece sobre las anteriores y sobre el recurso raíz. El lanzador descubre recursos aunque solo existan en una capa activa. Los diagnósticos indican la ruta física del recurso seleccionado.

En Fabric Loader 0.20.1 sobre Java 25 y en Pumpkin 26.3, el mismo JAR de prueba declaró capas de oro, hierro y esmeralda para el Overworld. Los dos servidores generaron esmeralda en `(8, -61, 8)` desde la última capa activa. Otro JAR declaró `overlay:copper_hills` solo dentro de un overlay y ambos servidores generaron cobre en `(8, 3, 8)`.

Un cliente estándar visitó ambos mundos en Pumpkin con FreshGreeting activo y recuperó los dos bloques de diamante que había guardado. Entre arranques se renombró el JAR del Overworld y se alteró un recurso de una capa inactiva. Se reutilizó el ELF del plugin y el servidor funcionó sin JVM. Cambiar en una copia el recurso de la capa activa provocó el rechazo y dejó intactos los 34 archivos del guardado.

El JAR publicado de Nullscape 2.0.1 ya supera la lectura de sus `overlays`. También requiere sus sustituciones de tipos, biomas, ruido, funciones de densidad, reglas de materiales y otros registros. [Referencia de Nullscape en Fabric](REFERENCE.md#dimensiones-nuevas-y-generación-del-end-en-fabric-263)

### Listas de biomas por clima en JARs Fabric

El lector acepta `biome_source.type = minecraft:multi_noise` con una lista `biomes` además de los presets vanilla. Cada entrada resuelve un bioma del registro y define temperatura, humedad, continentalidad, erosión, profundidad, rareza y `offset`. Se admiten puntos y rangos inclusivos de −2 a 2 para los seis ejes y un `offset` de 0 a 1. El host valida nombres y rangos antes de abrir el mundo.

Pumpkin construye un índice R-tree por lista durante el arranque y lo usa para generar los biomas de los chunks y consultar `locate biome`. El guardado conserva la lista y el perfil verifica su huella al reabrir el mundo. Queda verificar la paridad de selección cuando dos entradas tienen la misma distancia climática. [Parche del host aislado](experiments/explicit-climate-biomes.patch)

Con semilla 881, Fabric Loader 0.20.1 sobre Java 25 y Pumpkin 26.3 leyeron los mismos dos JAR con nombres de archivo distintos de sus identificadores. El JAR del End alternó `end_midlands` y `the_end` según la erosión. El de `climate:valley` eligió bosque a Y=−32 y llanura a Y=168 en las dos columnas comprobadas. Coincidieron los biomas de los ocho puntos. En Pumpkin, `locate biome` localizó bosque en `(8, -32, 8)` y `end_midlands` en `(8, 63, 8)`. Un rango de erosión invertido se rechazó antes de crear un mundo.

Un cliente estándar visitó ambas dimensiones y, tras reiniciar, recuperó su posición en el valle y los bloques de oro guardados en los dos mundos. FreshGreeting saludó al jugador en ambos arranques. Se reutilizó su ELF y los mapas de memoria del servidor confirmaron la ausencia de JVM. Una prueba del host verificó el guardado y la lectura NBT de puntos, pares y rangos con nombre.

### Etiquetas de biomas en JARs Fabric

El lector admite `data/<namespace>/tags/worldgen/biome/<ruta>.json` en JAR Fabric de datos. El host combina las entradas de una etiqueta de varios JAR, resuelve las referencias `#etiqueta` declaradas por ellos y conserva los miembros vanilla de una etiqueta ampliada. Las referencias opcionales ausentes se omiten. Los ciclos, miembros obligatorios ausentes y declaraciones `replace: true` se rechazan antes de abrir el mundo.

El host publica las etiquetas resueltas una vez y Pumpkin reutiliza sus IDs en los comandos, las comprobaciones de bioma y el registro que recibe Minecraft Java 26.3. Las referencias anidadas de los JAR se resuelven durante el arranque y las etiquetas vanilla incorporadas en Pumpkin parten de su lista de miembros precompilada. [Parche del host aislado](experiments/fabric-biome-tags.patch)

Se copiaron los mismos dos JAR de etiquetas a Fabric Loader 0.20.1 sobre Java 25 y a Pumpkin 26.3. Ambos combinaron dos definiciones de `grove:group/wooded`. `grove:search` referenció el grupo, y el primer JAR añadió el bosque a `minecraft:is_end`. Los seis resultados de `execute if biome` coincidieron entre el valle de prueba y el End. En Pumpkin, `locate biome #grove:search` devolvió `forest` y `end_midlands` en las posiciones comprobadas.

Un cliente 26.3 instrumentado leyó `forest` con ID 22 y `end_midlands` con ID 19 en `grove:search`. También comprobó que `minecraft:is_end` conservaba los biomas vanilla y añadía el bosque. Tras reiniciar, se repitieron las consultas, se recuperaron los dos bloques de diamante guardados y el plugin FreshGreeting reutilizó su ELF. El servidor funcionó sin JVM en ambos arranques.

El inventario de Nullscape 2.0.1 ya lee `data/c/tags/worldgen/biome/end_islands.json` y se detiene en `data/c/worldgen/biome_colors.json`. La ejecución del mod sigue requiriendo las sustituciones de biomas vanilla, atributos y comportamientos adicionales de sus biomas propios y otros registros de generación.

### Biomas propios en JARs Fabric

El lector descubre `data/<namespace>/worldgen/biome/<ruta>.json` en JAR Fabric de datos. El perfil admite biomas con namespace propio, clima, colores de agua, cielo, niebla y vegetación, y referencias a elementos de generación vanilla que Pumpkin implementa. Los carvers, las reglas de aparición de criaturas, los atributos de audio y partículas y las sustituciones de biomas vanilla quedan pendientes.

El host ordena las definiciones por identificador, asigna hasta 61 IDs adicionales dentro de la paleta Java de siete bits de Pumpkin 26.3 y sincroniza su NBT con el cliente. El generador, las etiquetas y las consultas del juego usan el mismo registro. Anvil guarda nombres completos. El perfil registra las huellas de las definiciones y exige conservarlas al reabrir el mundo. [Parche del host aislado](experiments/fabric-biomes.patch)

Dos JAR con nombres de archivo distintos de sus identificadores añadieron `orchard:bloom` y `orchard:frost`. La lista climática de `orchard:basin` seleccionó Bloom a Y=−32 y Frost a Y=168 en `(8,8)` y `(42,48)`. Fabric Loader 0.20.1 sobre Java 25 y Pumpkin 26.3 coincidieron en las consultas y en los nombres de las paletas Anvil de las cuatro posiciones. Un cliente 26.3 instrumentado comprobó el bioma de los chunks recibidos, los colores de agua, la precipitación y la etiqueta `orchard:samples`.

Se añadió `a:mist` y se renombró uno de los JAR antes de reiniciar el mismo mundo. Bloom y Frost pasaron de los IDs 67 y 68 a 68 y 69. El cliente volvió a recibir los biomas correctos, recuperó los cuatro bloques de diamante y recibió el saludo de FreshGreeting. Se reutilizó su ELF y el proceso servidor carecía de JVM en ambos arranques. En dos copias del guardado, retirar Mist o cambiar el color de Frost provocó un rechazo con los SHA-256 de los 32 archivos intactos.

### Dimensiones mineras de Every Mining Dimension

El perfil de Minecraft 26.3 verifica el SHA-256 del JAR Fabric 3.0.0 y lee `data/everyminingdimension/dimension` y `dimension_type` al arranque. El adaptador entrega al host los tipos de dimensión y los ajustes planos. El host asigna los ID de Java después de los tipos vanilla y conserva las claves del mundo y del tipo por separado. Pumpkin genera los chunks y guarda las regiones Anvil en `world/dimensions/everyminingdimension/`. El parche se aplica sobre el checkout aislado. [Parche](experiments/dynamic-dimensions.patch) · [Arranque](../../README.md#dimensiones-mineras-en-pumpkin-263)

Un cliente Minecraft 26.3 con Fabric e instrumentación de lectura comprobó los tipos sincronizados y los bloques recibidos. En las dimensiones mineras Overworld, Nether y End recibió roca madre a Y=-64, Y=0 e Y=0. A Y=63 observó césped, netherrack y piedra del End. Tras poner un bloque de oro a Y=70 en cada dimensión y reiniciar, el jugador volvió a la dimensión End minera y comprobó que las tres conservaban el bloque. Las transiciones se ejecutaron desde la consola con `execute in … run tp …`. El host conserva la confirmación pendiente cuando recibe otra de un teletransporte anterior.

HNoJoinMessage y CommandBlocker cargaron dos módulos ELF en el mismo proceso. Tras reiniciar se reutilizaron ambos. Los mapas de memoria del servidor carecían de `libjvm` y `libjli`. Retirar el JAR minero de una copia del mundo provocó un rechazo antes de abrirlo y conservó los hashes de sus 45 archivos. La generación básica se obtiene de los datos del JAR. El ensayo de los bloques de teletransporte se describe abajo. El entrypoint Java, las decoraciones de biomas y el comportamiento ambiental completo quedan pendientes.

### Bloques de teletransporte minero

El compilador comprueba el JAR publicado y lee los métodos `useWithoutItem` y `teleportPlayer` de los tres bloques. Valida las claves y los saltos usados por este perfil y extrae del bytecode la altura de llegada y el desplazamiento al centro de la columna. Cranelift genera las tres funciones de destino en un ELF. El adaptador registra bloques e ítems con las claves originales y anuncia los IDs al cliente Fabric. Cuando se usa un bloque en el Overworld, Pumpkin coloca su pareja en la dimensión minera y guarda el origen en `fabric:attachments` con la clave `everyminingdimension:overworld_portal_pos`. Los tres destinos comparten ese dato de jugador según el contrato del JAR. [Arranque](../../README.md#dimensiones-mineras-en-pumpkin-263)

Fabric Loader 0.20.1 sobre Java 25 y Pumpkin ejecutaron el mismo recorrido con un cliente Minecraft 26.3 instrumentado para enviar el clic derecho. En los dos servidores, los bloques llevaron al jugador a Y=64 en las dimensiones mineras Overworld, Nether y End. Los retornos de Overworld y Nether lo dejaron en Y=200 en sus respectivas columnas de origen. Se guardó al mismo jugador en el End minero y, tras reiniciar, su bloque de vuelta lo devolvió a `(14.5, 200, 8.5)`. La prueba colocó los bloques iniciales con `setblock` y comprobó desde el cliente la identidad de cada bloque de vuelta generado por el mod.

Pumpkin cargó tres ELF, uno para los bloques y dos para HNoJoinMessage y CommandBlocker. El segundo arranque reutilizó los tres y los mapas de memoria del proceso confirmaron la ausencia de JVM. La prueba unitaria del AOT cubre además el resultado de usar un bloque en una dimensión ajena a su recorrido. Las recetas, las reglas de aparición de criaturas y la conservación del impulso al teletransportarse quedan pendientes.

## Densidad de terreno en JARs Fabric

El lanzador descubre `worldgen/noise_settings` y `worldgen/density_function` en JAR de datos Fabric 26.3. Un generador `minecraft:noise` puede seleccionar ajustes con namespace propio. El workspace de compatibilidad resuelve las funciones entre los JAR instalados, detecta duplicados, ciclos y referencias ausentes y prepara las pilas de densidad, superficie y clima de Pumpkin. La huella guardada de la dimensión incluye los ajustes y las definiciones de sus dependencias transitivas. El host detecta cambios antes de abrir la partida.

El contrato inicial admite constantes, referencias, gradientes, interpolación con celdas de 4, 8 o 16 bloques, `add`, `sub`, `mul`, `min`, `max`, `abs`, `square`, `cube`, `half_negative`, `quarter_negative`, `squeeze`, `clamp`, `lerp`, `range_choice`, `slice`, operaciones de mezcla y `beardifier`. Los ajustes usan estados predeterminados de bloques registrados, una regla de material incorporada y `spawn_target` vacío. Quedan pendientes más referencias a funciones vanilla, los acuíferos y los reemplazos del registro de ajustes vanilla.

En un mundo con semilla 881, `shelf_terrain` generó una dimensión nueva con un gradiente Y de 1 a −1 entre 0 y 64 y un gradiente X de 0 a 1 entre 0 y 96. El primero procedía de un JAR independiente. `end_terrain` reemplazó el generador del End con sus propios ajustes. Interpoló dos gradientes verticales, de 1 a −1 y de 1,5 a −0,5 entre Y=0 e Y=64, con un peso de 0 a 1 entre Z=0 y Z=96 y celdas de 8×4. Los dos generadores usaron el bioma `minecraft:the_void`.

| Dimensión | X, Z | Primer Y de aire sobre la capa en Fabric y Pumpkin |
| --- | --- | ---: |
| `shelf:test` | 12, 8 | 36 |
| `shelf:test` | 60, 40 | 52 |
| `minecraft:the_end` | 12, 12 | 34 |
| `minecraft:the_end` | 60, 61 | 43 |

La comparación Anvil con Fabric Loader 0.20.1 sobre Java 25 encontró igualdad en los chunks alejados del origen, excluidos los bloques colocados para la prueba de persistencia. En los chunks del origen se observaron 256 diferencias por la plataforma de piedra de `the_void` en cada dimensión y 24 bloques adicionales de generación del End en Pumpkin. Las cuatro posiciones de la tabla coincidieron en altura y bloque de superficie.

Un cliente Fabric 26.3 visitó ambos mundos de Pumpkin con FreshGreeting activo. Pumpkin recuperó los cuatro bloques de diamante al reabrir la partida con un JAR renombrado, reutilizó el ELF del plugin con `PATH` vacío y se comprobó la ausencia de `libjvm` y `libjli` en los dos arranques. En copias del guardado, eliminar o cambiar la función del JAR compartido impidió abrir el mundo y dejó intactos los SHA-256 de sus 40 archivos.

El JAR publicado de Nullscape 2.0.1 sigue fuera del contrato. El diagnóstico actual señala `data/c/worldgen/biome_colors.json`.

## Parámetros de ruido en JARs Fabric

El cargador resuelve `minecraft:noise` por identificador en `worldgen/noise` de los JAR instalados. Usa las octavas, la amplitud base, los modificadores y la normalización declarados por el paquete. Con la misma semilla, el identificador del recurso selecciona la secuencia aleatoria del muestreador. Se admiten escalas XZ e Y y los desplazamientos opcionales que aporta cada función. La huella de la dimensión incluye los parámetros que consume, incluso si llegan desde otro JAR. La forma inicial acepta parámetros con namespace propio y ajustes con `legacy_random_source: false`.

Con semilla 881, un JAR independiente suministró tres recursos a los JAR que definen `shelf:test` y el generador del End. El primero usó normalización por defecto. El segundo combinó muestreo desplazado en X y Z con normalización `legacy` y un recurso con normalización desactivada. Ambos sumaron ruido a un gradiente vertical. Fabric Loader 0.20.1 sobre Java 25 y Pumpkin generaron las mismas capas en los cuatro puntos.

| Dimensión | X, Z | Primer Y de aire sobre la capa |
| --- | --- | ---: |
| `shelf:test` | 203, 187 | 38 |
| `shelf:test` | −249, 216 | 18 |
| `minecraft:the_end` | 215, 199 | 25 |
| `minecraft:the_end` | −241, 224 | 37 |

Se compararon 196.604 posiciones de bloque en los cuatro chunks Anvil, excluidos los cuatro bloques de diamante colocados por la prueba. Todas coincidieron. Un cliente Fabric 26.3 visitó los dos mundos, recuperó los cuatro bloques tras reiniciar y recibió el saludo de FreshGreeting en ambos arranques. El servidor reutilizó el ELF con `PATH` vacío y carecía de `libjvm` y `libjli`. También reabrió un guardado del perfil anterior con las mismas huellas de dimensión.

En dos copias del mundo, retirar el JAR de parámetros o cambiar la amplitud base de `sample:default` impidió abrir la partida. Los SHA-256 de sus 40 archivos se conservaron en ambos casos.

SHA-256 de los tres JAR de prueba usados en ambos motores.

| JAR | SHA-256 |
| --- | --- |
| `sampling_library.jar` | `be1703a1757221c3a06c16660a4588a5b62a78975b83c8e3b66badabdc91b18c` |
| `shelf_noise.jar` | `b76cf9b70ccfd5ea4c15322a83344f240faf12882c5a19468cc46a4efcde6166` |
| `end_noise.jar` | `2d38fd11253efe791ee44365b06f4aaa136dd4bd3f250aa589b6c7cc69bc313d` |

El cargador validó los 54 JSON de `worldgen/noise` extraídos sin cambios del JAR publicado de Nullscape 2.0.1 en un ensayo aislado. El JAR completo aún se detiene en `worldgen/biome_colors.json` en la ruta nativa.

## Curvas de densidad en JARs Fabric

El compilador admite `minecraft:spline` con puntos ordenados, valores constantes o curvas anidadas, `minecraft:distance_to_point` y `minecraft:cache`. Las referencias vanilla `minecraft:y`, `minecraft:shift_x` y `minecraft:shift_z` se resuelven en el motor. Los desplazamientos de este perfil requieren `legacy_random_source: false`.

Se preparó un JAR de prueba con los 48 JSON de funciones de densidad de `data/nullscape` y los 54 JSON de parámetros de ruido del JAR publicado de Nullscape 2.0.1. Los JSON se copiaron sin cambios. Otro JAR seleccionó `nullscape:noise_settings/final_density` y `nullscape:noise_settings/chunk_surface_level` para una dimensión de 304 bloques de altura con bioma `minecraft:the_void` y regla de material `minecraft:end`. Un tercer JAR definió un generador del End con una curva anidada, una función radial en caché y las referencias vanilla.

En ambos servidores se usó la semilla 881. Fabric Loader 0.20.1 sobre Java 25 y Pumpkin coincidieron en las 286.716 posiciones comparadas en cuatro chunks Anvil. La comparación excluyó los cuatro bloques de diamante colocados en la prueba de persistencia.

| Dimensión | X, Z | Primer Y de aire sobre la capa |
| --- | --- | ---: |
| `shelf:test` | 1280, 0 | 231 |
| `shelf:test` | 2048, 1536 | 40 |
| `minecraft:the_end` | 234, 234 | 18 |
| `minecraft:the_end` | 286, 269 | 18 |

Un cliente Fabric 26.3 visitó los dos mundos y recuperó los bloques tras reiniciar con el JAR de recursos renombrado. FreshGreeting ejecutó sus callbacks en Pumpkin, reutilizó el ELF con `PATH` vacío y el servidor funcionó sin JVM. Retirar el JAR de recursos o cambiar una derivada de `nullscape:elasticity/z` rechazó la apertura y dejó intactos los SHA-256 de los 52 archivos del mundo. Un guardado del perfil anterior reabrió con las mismas huellas de dimensión.

SHA-256 de los tres JAR usados en ambos motores.

| JAR | SHA-256 |
| --- | --- |
| `nullscape_graph.jar` | `e8cb96c960896ec9f5289ff548a19fb30ec8bcaee61f89e36cd0de126871aa65` |
| `shelf_graph.jar` | `0c5c0e8360e748b301923f6a779f1578d2462f502422a8faf2ef02710c2bc8b0` |
| `end_spline.jar` | `8b3da32a20a75e033a48cfe0603a1442afd3f26c0371752fe2bff9af8947298b` |

El ensayo aisló las funciones de densidad y los parámetros. La activación directa del JAR publicado sigue pendiente, con el primer rechazo en `data/c/worldgen/biome_colors.json`. También quedan los recursos de la dimensión completa, sus biomas, reglas de material y elementos de generación.

## Reglas de material en JARs Fabric

Los ajustes de ruido aceptan reglas inline o por identificador. El cargador resuelve reglas y condiciones de `worldgen/material_rule` y `worldgen/material_condition`, incluso desde JAR distintos. Las secuencias conservan el orden, y el host comprueba nombres y propiedades de los bloques antes de abrir el mundo. Las reglas admitidas seleccionan estados mediante condiciones de bioma, umbrales de parámetros de ruido propios y profundidad de suelo o techo. Los recursos referenciados intervienen en la huella de la dimensión.

Se copiaron sin cambios las cinco reglas y las cuatro condiciones del JAR publicado de Nullscape 2.0.1 en dos JAR de prueba. Los datos de densidad y octavas llegaron desde un tercer JAR. Se usaron biomas de prueba con los identificadores que consultan las reglas y se seleccionó `nullscape:main` en los dos generadores del ensayo anterior. En la dimensión nueva se fijó `nullscape:void_barrens` y en el End se fijó `nullscape:shadowlands`.

| Dimensión | X, Z | Primer Y de aire | Bloque de superficie |
| --- | --- | ---: | --- |
| `shelf:test` | 1280, 0 | 231 | `minecraft:basalt[axis=y]` |
| `shelf:test` | 2048, 1536 | 40 | `minecraft:smooth_basalt` |
| `minecraft:the_end` | 234, 234 | 18 | `minecraft:dead_horn_coral_block` |
| `minecraft:the_end` | 286, 269 | 18 | `minecraft:dead_tube_coral_block` |

Fabric Loader 0.20.1 sobre Java 25 y Pumpkin coincidieron en 286.716 estados de bloque de cuatro chunks Anvil con semilla 881. La comparación descomprimió las paletas y interpretó la representación abreviada de basalto en Fabric como su estado por defecto, `axis=y`. Se excluyeron los cuatro bloques de diamante colocados durante la partida. El cliente recuperó los cuatro al reabrir el mismo mundo. FreshGreeting reutilizó su ELF con `PATH` vacío y el servidor funcionó sin JVM. Retirar el JAR de reglas o cambiar un umbral rechazó el arranque y conservó los SHA-256 de los 52 archivos del guardado.

| JAR de prueba | SHA-256 |
| --- | --- |
| `surface_condition.jar` | `557ac1912d2c5297ccc2d12d43be7681bc3fbc696b1f50119f6504bf3b037f0a` |
| `surface_rule.jar` | `17ca47572f4e349740ba6e94fc057b9db2b52d19f5160d9a2e7a4da23bfb949c` |
| `surface_biomes.jar` | `dc8081d60c25f740c987aff163d652b23fefacc4be0255c8c34e68cf5681becb` |
| `nullscape_graph.jar` | `e8cb96c960896ec9f5289ff548a19fb30ec8bcaee61f89e36cd0de126871aa65` |
| `shelf_graph.jar` | `5cb2dddc3df25783339f7f214940d4abe11ed4d144c61278a0af7e92ea09a231` |
| `end_spline.jar` | `26301c275092f5073abff67eace14bf7839af38720649a105c584091e9ad8fba` |

El JAR publicado todavía se rechaza en `data/c/worldgen/biome_colors.json`. Sus definiciones del End, biomas y elementos de generación siguen pendientes de integrar en el perfil.

## Flat Bedrock en el Overworld y el Nether

El perfil admite reemplazos declarativos de `minecraft:bedrock_floor` y `minecraft:bedrock_roof`. Comprueba el descriptor Fabric y sigue las llamadas estáticas sin argumentos del inicializador. Los constructores y métodos alcanzables deben ser vacíos, salvo esas llamadas y la construcción base. Rechaza Mixins activos y complementos de configuración. El JAR publicado de Flat Bedrock 26.3.0.1 pasa estas comprobaciones. El arranque usa las reglas del JAR por identificador y prepara las secuencias de superficie antes de generar chunks. [JAR y SHA-256 fijados](../../worldgen-artifacts.lock) · [Parche del host aislado](experiments/fabric-surface-rule-overrides.patch)

La prueba usa Minecraft Java 26.3, Fabric Loader 0.20.1, Fabric API 0.166.2+26.3 y semilla 20261119. En cada motor genera los chunks (1, 1) del Overworld y del Nether con y sin el JAR original. Cuenta la roca madre de las capas de 16 × 16 bloques, restaura cada capa y repite la comprobación tras reiniciar. El host nativo ejecuta la prueba con el plugin Bukkit FreshGreeting desde la caché, con `PATH` vacío y sin JVM. Las sustituciones se aplican al generar chunks nuevos. [Comparador](../../benchmarks/bedrock_rules.py)

Fabric y Pumpkin obtuvieron los mismos recuentos en las seis capas. Los recuentos con el mod se conservaron tras reiniciar.

| Dimensión | Y | Control | Con Flat Bedrock |
| --- | ---: | ---: | ---: |
| Overworld | −64 | 256 | 256 |
| Overworld | −63 | 207 | 0 |
| Nether | 0 | 256 | 256 |
| Nether | 1 | 200 | 0 |
| Nether | 126 | 212 | 0 |
| Nether | 127 | 256 | 256 |

```bash
python3 -B benchmarks/bedrock_rules.py \
  --java /ruta/java25/bin/java --launcher /ruta/lanzador --host /ruta/host \
  --fabric-template /ruta/plantilla-fabric --native-template /ruta/plantilla-pumpkin \
  --work /ruta/nueva/flat-bedrock
```

## Cleaner Caves y Flat Bedrock juntos

Se instalaron los JAR publicados de Cleaner Caves 1.1 y Flat Bedrock 26.3.0.1 en `mods/`. El host registró las 14 colocaciones de Cleaner Caves y las reglas de roca madre de Flat Bedrock. Pumpkin arrancó con FreshGreeting en `plugins/`, reutilizó el módulo del plugin con `PATH` vacío y funcionó sin JVM. Fabric Loader 0.20.1 cargó los mismos mods con Fabric API 0.166.2+26.3. [Artefactos fijados](../../worldgen-artifacts.lock)

Se compararon los chunks (1, 1), (2, 1) y (1, 2) del Overworld, generados con semilla 20261119 y guardados en Anvil. Los números son totales de las tres muestras. Las rocas y el mineral se contaron entre Y=0 y Y=63.

| Bloques | Fabric sin mods | Pumpkin sin mods | Ambos con mods y tras reiniciar |
| --- | ---: | ---: | ---: |
| Andesita | 3.262 | 3.174 | 0 |
| Diorita | 3.447 | 3.463 | 0 |
| Granito | 2.446 | 2.394 | 0 |
| Mineral de hierro | 133 | 133 | 125 |
| Roca madre en Y=−64 | 768 | 768 | 768 |
| Roca madre en Y=−63 | 631 | 631 | 0 |

## Tipos de dimensión vanilla en JARs Fabric

Un JAR que sustituye una dimensión vanilla puede aportar su tipo con el mismo identificador. El host conserva la ruta del mundo y reemplaza los datos del registro Java en su posición original. La definición forma parte de la huella que el host comprueba al reabrir el guardado. El contrato incluye tamaño, luz, atributos de color, reglas de camas y anclas, audio ambiental y referencias a relojes y líneas de tiempo vanilla admitidas.

La prueba usó el tipo de dimensión del End de Nullscape 2.0.1 con generadores y biomas de prueba. El cliente instrumentado de Minecraft Java 26.3 confirmó el ID numérico 2, altura y altura lógica 384, `min_y=0`, luz ambiente de 0,1, tiempo fijo y cielo del End. También recibió bloques por encima de Y=255. Las superficies del End estuvieron en Y=305 y el primer bloque de aire en Y=306 en las dos posiciones comparadas. La dimensión adicional conservó sus alturas de 231 y 40 como primer Y de aire según la posición.

Fabric Loader 0.20.1 con Java 25 y Pumpkin coincidieron en 352.252 estados de bloque repartidos en cuatro chunks Anvil con semilla 881. La comparación excluyó los cuatro bloques de diamante colocados durante la partida. Pumpkin recuperó los cuatro al reiniciar, reutilizó el ELF de FreshGreeting con `PATH` vacío y funcionó sin JVM. Cambiar la luz ambiente del tipo en una copia del mundo rechazó la apertura y conservó intactos los SHA-256 de sus 52 archivos. El host también reabrió un guardado del perfil anterior con sus huellas originales.

El tipo declarativo original tiene SHA-256 `8bd10252c39f8b839b65e4d1e0833dfede8f56b6c60ceab875214e90a209f16b`. El JAR de prueba que lo empaquetó con el generador tiene SHA-256 `679b564fea2fa67b275c6a48de32554273b306a1de92f8b0a0c7bdc7caaffd5c`. Para los demás JAR del ensayo se reutilizaron los artefactos de la prueba de reglas de material.

La integración del tipo está en un parche versionado dentro del workspace de compatibilidad. El script de construcción lo aplica en el checkout aislado del motor. El JAR completo de Nullscape aún requiere los ajustes de ruido vanilla sustituidos, sus biomas y más registros de generación.

## Reemplazo de ajustes de ruido vanilla

El lector admite archivos de ajustes de ruido de hasta 64 KiB. El host resuelve las propiedades del bloque base y acepta la declaración explícita del estado por defecto del agua, la lava o el aire. La prueba del host generó basalto con el eje X. Una copia de un guardado anterior de Nullscape reabrió con FreshGreeting en caché nativa y sin JVM, conservando la huella de los ajustes.

Un JAR Fabric puede aportar un reemplazo de `worldgen/noise_settings` para un ajuste vanilla conocido. La dimensión vanilla correspondiente debe seleccionarlo explícitamente para que su guardado registre la dependencia. Los mapas `spawn_target` de ajustes para otras dimensiones se validan y se conservan en la huella. El lanzador rechaza su uso en ajustes personalizados del Overworld porque allí la búsqueda del punto de aparición puede requerir evaluar densidades arbitrarias.

El ensayo empaquetó los tres archivos originales de Nullscape 2.0.1 que definen el End en `end_settings.jar`, SHA-256 `ca1e73d70897a0883776081d93c96614f84088258f91376198336629e8bc2e9f`. Los demás JAR aportaron sus funciones de densidad, ruido y reglas de material extraídas, además de los biomas de prueba del ensayo anterior. El ajuste conserva el nombre `minecraft:end`, una altura de ruido de 304 bloques y un tipo de dimensión con altura de 384 bloques.

La comparación usó la semilla 881 en Fabric Loader 0.20.1 sobre Java 25 y un host nativo con optimización nivel 2 en los crates de generación y utilidades. Se ejecutó la etapa de ruido de Pumpkin en los chunks (80, 0) y (128, 96), y se comparó contra el Anvil de Fabric. Las 196.465 posiciones de aire y piedra del End coincidieron. Fabric también había añadido 129 bloques de planta de chorus y 14 flores en posiciones de aire en la salida de la etapa de ruido. En las coordenadas X/Z (1280, 0) y (2048, 1536), los primeros bloques de aire sobre la superficie estuvieron en Y=231 y Y=40.

El proceso de juego cargó el End y el ELF de FreshGreeting, se reinició con `PATH` vacío y funcionó sin JVM. Cambiar el nivel del mar del ajuste vanilla en la instancia de prueba rechazó la reapertura y conservó los SHA-256 de los 14 archivos del guardado. Un mundo del perfil anterior mantuvo sus huellas de dimensión.

Antes de la corrección, el cliente quedó esperando el primer chunk del End durante más de 220 segundos. Las pilas de seis workers de generación mostraron la espera en la caché de fortalezas de `StructureStart`. Durante la inicialización local del `OnceLock`, un `join` de Rayon podía tomar otro trabajo de chunk que volvía a entrar en la misma caché. El [parche de la caché de fortalezas](experiments/stronghold-cache-fallback.patch) usa un cálculo secuencial dentro de la inicialización local y conserva el cálculo paralelo del trabajo en segundo plano. El script aplica el parche en la copia aislada de Pumpkin.

Con el host corregido y el cliente Fabric 26.3, los chunks se recibieron en 7,12 y 1,61 segundos en el arranque frío, y en 4,01 y menos de 0,01 segundos tras reiniciar. El cliente confirmó las alturas de superficie de la prueba, la altura de dimensión de 384 bloques y la luz ambiente de 0,1. Recuperó los dos diamantes de prueba tras el reinicio. El servidor reutilizó el ELF de FreshGreeting con `PATH` vacío y funcionó sin JVM.

Los dos chunks completos en Anvil coincidieron con Fabric en 196.606 estados de bloque, incluidas las propiedades de las plantas y flores de chorus, y 3.072 muestras de bioma. Se excluyeron los dos diamantes colocados durante la prueba.

## Acuíferos configurables en JARs Fabric

El host compila las seis funciones de `aquifers` y resuelve las referencias de ruido vanilla con el registro del motor. Comparte la estimación de superficie cuando ambas expresiones coinciden y usa un muestreador propio cuando difieren. Incluye las funciones y parámetros transitivos del acuífero al verificar la huella del guardado. [Parche del host aislado](experiments/fabric-aquifers.patch)

Un JAR de prueba con SHA-256 `2d88d1e6251a14b0b437914790f4ee916f90775813717e99bbac99ce46fba57c` añadió tres dimensiones de ruido. Con semilla 20261119 se comparó el agua guardada del chunk (1, 1) entre Y=−32 e Y=47. Fabric 26.3 y Pumpkin coincidieron en posición y estado de 14.848 bloques con superficie del acuífero en 44,75 y exclusión cero. Fijar la exclusión a uno dejó el chunk seco. Bajar la superficie a 10,75 con la exclusión activa produjo 5.835 bloques. La primera ejecución de Pumpkin produjo dos bloques de agua adicionales en ese caso. El orden de desempate de los centros corrigió las dos posiciones. Ambos motores conservaron sus resultados al reiniciar y Pumpkin reutilizó FreshGreeting desde caché con `PATH` vacío y sin JVM.

El inventario del JAR publicado de Amplified Nether 1.3.0 acepta el campo `aquifers` y sus colocaciones que usan `count` sin prefijo.

## Selección automática de ajustes vanilla

El host toma del preset normal la referencia de ruido de cada dimensión vanilla. Cuando un JAR reemplaza los ajustes de esa referencia, el host registra el generador y la huella de los ajustes en el guardado. Una declaración explícita de dimensión conserva la selección de su generador.

Un JAR de prueba reemplazó `minecraft:nether` con densidad sólida y una regla de oro. El JAR aportó los ajustes y la regla de material. Fabric 26.3 y Pumpkin generaron y conservaron al reiniciar los 4.096 bloques de oro de la sección Y=64 a Y=79 del chunk (1, 1). Pumpkin ejecutó FreshGreeting desde caché sin JVM. En una copia del mundo, cambiar el nivel del mar impidió reabrir el guardado y conservó los SHA-256 de sus 20 archivos.

El JAR completo de Amplified Nether supera la selección automática de `minecraft:nether`.

## Splines y ruido combinado de JARs Fabric

El compilador conserva el orden de los puntos de las splines. El host usa la búsqueda de tramos de Minecraft, incluidas ubicaciones repetidas o fuera de orden. El operador `old_blended_noise` valida los cinco parámetros del codec y usa el muestreador de terreno de Pumpkin. [Parche del host aislado](experiments/fabric-spline-order.patch)

Un JAR de prueba incluía una spline de puntos fuera de orden y el recurso intacto `base_3d_noise.json` de Amplified Nether 1.3.0. Con semilla 20261119, Fabric 26.3 y Pumpkin coincidieron en las posiciones de 12.288 bloques sólidos de la spline y 4.744 del ruido. La muestra se tomó del chunk (1, 1) de cada dimensión, entre Y=−32 e Y=47. Ambos resultados se conservaron al reiniciar. Pumpkin reutilizó FreshGreeting desde caché con `PATH` vacío y sin JVM.

Durante la primera solicitud de ambos chunks, el proceso Fabric registró 722 MiB de RSS y 11,65 s de CPU. El host Pumpkin de desarrollo registró 174 MiB y 53,83 s de CPU. El ensayo usó cuatro workers Rayon y Java con `ActiveProcessorCount=4`. Cada medición corresponde a una ejecución.

El inventario del JAR completo supera `amplified_nether:math/sloped_cheese` y `amplified_nether:math/base_3d_noise`.

## Varios plugins Bukkit en una instancia Fabric

`check-content-aot` muestra cada JAR de anuncios que puede traducir y rechaza dos descriptores con el mismo nombre, incluso si difieren solo en mayúsculas. `run-content-aot` prepara un módulo por plugin. Los callbacks de un mismo evento se ejecutan de `NORMAL` a `HIGHEST`, en orden de activación dentro de cada prioridad. El último cambio determina el mensaje. Descargar un plugin retira sus callbacks sin retirar los de los demás.

La prueba partió de una carpeta vacía. `prepare-content-aot <instancia> --mining-dimensions --command-blocker` instaló Every Mining Dimension, HNoJoinMessage y CommandBlocker. Se añadieron los JAR originales de Amplified Nether, Simple Playtime Command y SimpleJoinMessages, comprobando sus hashes. `prepare-content-client <cliente> --instance <instancia>` instaló Fabric API y Every Mining Dimension para el cliente Fabric 26.3. El servidor creó su configuración y un mundo Anvil con seis dimensiones, sin copiar una configuración ni un mundo previos. [Hashes de generación](../../worldgen-artifacts.lock) · [Hashes de comandos](../../fabric-command-artifacts.lock) · [Hashes de plugins](../../content-artifacts.lock)

En Paper 26.3 y Pumpkin, HNoJoinMessage suprimió los anuncios de SimpleJoinMessages al ejecutarse con prioridad superior. En Pumpkin, al descargar HNoJoinMessage durante la partida, el siguiente anuncio de despedida de SimpleJoinMessages apareció. `/playtime` leyó al jugador conectado. El cliente cruzó a las tres dimensiones mineras y volvió del End minero tras reiniciar. El techo del Nether modificado se comprobó en Y=255 y permaneció tras guardar y reabrir. El arranque en caliente reutilizó los cinco ELF con `PATH` vacío y sin `libjvm` ni `libjli` en el proceso del servidor.

En la misma instancia, seis arranques en caliente con el binario de depuración y cuatro CPU alternaron SimpleJoinMessages solo y ambos plugins de anuncios. La mediana al anunciar disponibilidad fue de 165 ms en ambas configuraciones. El RSS mediano fue de 122,1 y 123,1 MiB, respectivamente. Los tiempos estuvieron entre 160 y 427 ms. La muestra corresponde al arranque sin jugadores.

### Instalación automática del perfil de generación

`prepare-content-aot <instancia> --worldgen --command-blocker` prepara los seis JAR fijados de la prueba anterior. Descarga los que faltan en una carpeta temporal de la instancia y verifica los hashes, la selección de mods y las identidades de los plugins antes de publicar las descargas. Si ya existe un JAR fijado con otro nombre, lo reutiliza. La configuración de CommandBlocker se crea solo si falta.

El comando se ejecutó desde una carpeta vacía. Después de renombrar los JAR de Amplified Nether y Simple Playtime Command y editar las reglas de CommandBlocker, se repitió la preparación con `PATH` vacío. El conjunto de archivos y sus hashes se conservaron. Un JAR de plugin reempaquetado con el mismo nombre de SimpleJoinMessages provocó un diagnóstico de duplicado sin instalar el segundo JAR ni escribir la configuración. Una descarga con un hash incorrecto y una instancia Forge también se rechazaron antes de publicar archivos.

El host creó el mundo y ejecutó `/playtime` con un jugador conectado. El cliente Fabric 26.3 cruzó las tres dimensiones mineras y volvió del End minero al reabrir. El techo del Nether permaneció en Y=255. Se verificó el aviso de despedida tras descargar HNoJoinMessage y se reabrió el mundo con los cinco ELF en caché, `PATH` vacío y sin JVM en el servidor. [Comandos de instalación](../../README.md#preparar-una-partida-con-dimensiones-generación-y-plugins)

### Instalación desde el paquete Linux

`bash tools/build-content-host.sh <checkout-nuevo> --bundle` construye el lanzador y el host de la misma revisión del workspace, aplica los parches en el checkout fijado y empaqueta ambos binarios de release con la guía, la licencia y las revisiones de origen. [Guía de instalación](BUNDLE.md)

En Linux x86-64 se extrajo el paquete de 32,3 MiB en un directorio temporal fuera del repositorio. Los binarios resultantes requieren glibc 2.39. El lanzador descargó y verificó los seis JAR del perfil de generación y preparó el directorio de un cliente Fabric 26.3. El cliente cruzó a las tres dimensiones mineras. Se comprobó `/playtime` con el jugador conectado y el aviso de despedida de Bukkit al descargar HNoJoinMessage. Al reabrir el mundo se conservó la posición en el End minero y el portal devolvió al jugador al Overworld. El techo de Amplified Nether se verificó en Y=255 en ambos arranques. El servidor generó cinco módulos nativos en frío y los reutilizó con `PATH` vacío. En ambos procesos se comprobó la ausencia de `libjvm` y `libjli`.

### Bedrock to Obsidian desde el JAR publicado

El lector de recursos Fabric acepta el empaquetado multiplataforma de Modrinth cuando la única clase adicional es el wrapper con constructor vacío. Verifica la clase y su bytecode antes de cargar los datos. Minecraft 26.3 busca las funciones en `function/` y sus etiquetas en `tags/function/`. Las copias en las rutas plurales antiguas se ignoran. La prueba de inventario admite el JAR original renombrado, resuelve una sola función de tick y rechaza una variante con el constructor alterado. [JAR publicado y SHA-256](../../worldgen-artifacts.lock)

Con Bedrock to Obsidian 2.1, un cliente Fabric activó la función de tick cerca de dos bloques de control en el Overworld y el Nether. Fabric 26.3 y Pumpkin cambiaron la roca madre colocada para la prueba por obsidiana, dejaron intacto el oro contiguo y recuperaron ambos bloques al reiniciar. La instancia Fabric de control conservó la roca madre. Pumpkin abrió la partida con el JAR original y SimpleJoinMessages en una carpeta nueva. El plugin se compiló en frío y se reutilizó con `PATH` vacío al reabrir. Ambos procesos Pumpkin funcionaron sin JVM. [Comparación reproducible](../../benchmarks/bedrock_to_obsidian.py)

## Altura de dimensiones vanilla desde JARs Fabric

Un archivo independiente `data/minecraft/dimension_type/<dimensión>.json` puede cambiar `height` y `logical_height` del Overworld, Nether o End. El inventario rechaza duplicados. El host verifica los demás campos contra el tipo vanilla del registro Java, conserva su ID y actualiza las alturas del servidor y del cliente. El generador predeterminado se conserva. La definición se guarda en el manifiesto del mundo, que impide abrirlo si se quita el JAR o cambian las alturas.

Amplified Nether Height 1.5+26.3 se instaló desde el JAR publicado. Con la semilla 20261119, Fabric 26.3 y Pumpkin conservaron el techo de roca madre en Y=127 y aire en Y=128. Ambos aceptaron un bloque de esmeralda en Y=383 y rechazaron colocar bloques en Y=384. El control de Fabric con la misma semilla y sin el JAR rechazó Y=383. Ambos recuperaron la esmeralda tras reiniciar. [JAR y hash](../../worldgen-artifacts.lock)

Un cliente Fabric 26.3 recibió el tipo del Nether con mínimo Y=0, altura 384 y altura lógica 256 en ambos servidores. Al viajar al Nether también recibió el bloque guardado en Y=383. En la sesión de Pumpkin, SimpleJoinMessages emitió los avisos de entrada y salida y Simple Playtime Command devolvió el tiempo del jugador. El servidor arrancó con `PATH` vacío, reutilizó ambos ELF y no cargó una JVM.

Un JAR de prueba modificó solo las alturas de Overworld y End y ambos tipos se cargaron juntos. Las pruebas negativas rechazaron cambiar `water_evaporates` en el tipo independiente, retirar el JAR requerido por un guardado y cambiar su altura lógica. Se admite una altura física entre 16 y 384 en múltiplos de 16.

## Fields desde el JAR publicado

Fields 1.1.0 para Minecraft 26.3 aporta una estructura jigsaw, un conjunto de colocación, un pool con ocho plantillas y una etiqueta de biomas. El lanzador descubre esos recursos por contenido. El JAR original arrancó en Pumpkin con SimpleJoinMessages en `plugins/`. Con la semilla 20261119, Fabric Loader 0.20.1 y Pumpkin localizaron campos en `(800, -400)`, `(-912, -864)`, `(-480, 1312)` y `(-320, -880)`. Los dos servidores devolvieron las mismas coordenadas al reabrir el mundo. [JAR y hash](../../worldgen-artifacts.lock)

La edición publicada marca sus NBT con `DataVersion=5023` y usa `Name` y `Properties` en las paletas. Pumpkin admite esas claves. Fabric 26.3 localizó la estructura, pero dejó aire al colocar `fields:field_e` con `/place template`. En una copia de referencia se sustituyeron solo esas claves por `id` y `properties`. Fabric colocó los bloques con esa copia. En la colocación de `field_e` a Y=160 coincidieron los tipos en 16.326 de 16.335 posiciones. Fabric conservó 157 remolachas y Pumpkin 163. Los dos guardaron 180 bloques de tierra de cultivo. Se observaron diferencias en atributos como la edad del cultivo.

En los nueve chunks muestreados por campo, los tipos y las posiciones coincidieron para 661 bloques de cultivo, tierra de cultivo y heno entre la referencia con las claves actualizadas y Pumpkin. Pumpkin conservó nueve plantas de patata adicionales en el cuarto campo. El cliente Fabric recibió remolachas maduras sobre tierra de cultivo en `(-470, 64, 1325)` al visitar el mundo reabierto. SimpleJoinMessages ejecutó los avisos de entrada y salida con su ELF en caché, `PATH` vacío y sin JVM en el servidor.

En una instancia nueva creada con `prepare-content-aot --worldgen --command-blocker`, se añadió el JAR original de Fields. Pumpkin conservó los cultivos del Overworld y el techo de Amplified Nether en Y=255 al reiniciar. Every Mining Dimension, Simple Playtime Command y los tres plugins Bukkit cargaron en el mismo proceso. Las pruebas optativas `discovers_the_published_fields_structures` y `preserves_block_states_in_the_published_field_template` usan `PUMPKIN_FABRIC_FIELDS_JAR` para comprobar el inventario y la paleta.

## Amplified Nether desde el JAR publicado

El host acepta las condiciones de material `y_above` y `hole`, y resuelve los parámetros de ruido vanilla de `noise_threshold` con el registro de Pumpkin. Esto completa la carga del JAR publicado de Amplified Nether 1.3.0 para Minecraft 26.3. La prueba usó el SHA-256 fijado en [worldgen-artifacts.lock](../../worldgen-artifacts.lock).

Fabric 26.3 y Pumpkin generaron tres chunks del Nether con semilla 20261119. Se compararon los nombres de bloque guardados entre Y=0 e Y=255 con un control de cada servidor. Tras reiniciar se observaron dos cambios de nylium a netherrack en la muestra de Pumpkin. Fabric también registró dos cambios después de reabrir su mundo.

| Chunk del Nether | Coincidencias de tipo de bloque | Cambios frente al control en Fabric | Cambios frente al control en Pumpkin |
| --- | ---: | ---: | ---: |
| (1, 1) | 65.395 de 65.536 | 34.959 | 35.042 |
| (25, −14) | 65.536 de 65.536 | 27.805 | 27.752 |
| (−30, 32) | 64.351 de 65.536 | 22.402 | 22.358 |

Un cliente Fabric 26.3 con el JAR publicado entró en una copia del mundo reabierto de Pumpkin, recibió el saludo de FreshGreeting y visitó el Nether. El servidor confirmó la dimensión y ejecutó la despedida. En el servidor se reutilizó la caché nativa de FreshGreeting y se comprobó que el proceso no había cargado `libjvm` ni `libjli`.

Otra instancia cargó juntos los JAR publicados de Amplified Nether 1.3.0 y Cleaner Caves 1.1 con FreshGreeting. En la muestra del Overworld, Cleaner Caves retiró 1.050 bloques de andesita, 917 de granito y 917 de diorita respecto a la ejecución con Amplified Nether solo. Se generaron también los tres chunks del Nether. Al reabrir la instancia con la caché de FreshGreeting y sin JVM, se conservó la muestra del Overworld y cambió un tipo de bloque en el Nether.

### CPU y memoria durante la generación

Se hicieron dos arranques desde mundos nuevos por motor, por turnos, con afinidad a las mismas cuatro CPU lógicas y sin clientes. La medición empezó cuando el servidor aceptó comandos y terminó al cargar los tres chunks del Nether y el control del Overworld. Fabric usó Java 25 con `-Xms384m -Xmx1200m -XX:ActiveProcessorCount=4`. El host de Pumpkin usó `opt-level=2` en `pumpkin-world` y `pumpkin-util` y la caché de FreshGreeting. El perfil de compilación del host incluye esas optimizaciones. La tabla presenta el promedio de las dos ejecuciones.

| Motor | Tiempo transcurrido | Tiempo de CPU del proceso | RSS al terminar la carga |
| --- | ---: | ---: | ---: |
| Fabric 26.3 | 8,38 s | 29,24 s | 750,5 MiB |
| Pumpkin Hybrid | 5,91 s | 15,58 s | 229,3 MiB |

## Metadatos de visores de mapas en JARs Fabric

El lector acepta `data/c/worldgen/biome_colors.json` y `data/c/worldgen/structure_icons.json` junto a recursos de generación admitidos. Son metadatos de visores de mapas. El host deja ambos recursos en el JAR original y los omite al construir los registros del servidor. La prueba de descubrimiento comprueba ambas rutas y conserva el rechazo de recursos desconocidos y bytecode Java. [Convención de Minecraft Datapack Map](https://github.com/jacobsjo/mc-datapack-map/wiki/Biome-and-Structure-Metadata)

`check-content-aot` con el JAR publicado de Nullscape 2.0.1 y el SHA-256 de `worldgen-artifacts.lock` superó esos metadatos. La tabla de botín de amatista fue el siguiente recurso que requirió soporte.

## Predicado de dimensión en tablas de botín

El cargador de datapacks de Pumpkin puede leer la tabla de amatista original de Nullscape. El evaluador de `location_check` del commit fijado trataba `dimension` como un campo desconocido. Como la segunda entrada de la tabla invierte la comprobación del End, el bloque soltaba amatista en los 24 intentos de cada dimensión. El [parche del host aislado](experiments/loot-location-dimension.patch) comprueba el identificador de la dimensión actual. Para identificadores sin namespace aplica el valor por defecto `minecraft`.

En una copia del mundo de prueba se habilitó un datapack que contenía solo la tabla original, sin editar. Con un cliente Fabric 26.3 manteniendo cargado el chunk de prueba, se ejecutó `/loot spawn <pos> mine <pos>` 24 veces en cada mundo. Con el parche se obtuvo un bloque en 3 de los 24 intentos del End y en los 24 del Overworld. La tabla fija una probabilidad de 1/8 en el End.

## Tablas de botín de bloques desde JARs Fabric

El lanzador descubre `data/<namespace>/loot_table/blocks/` en JARs Fabric de datos, aplica la selección de overlays y rechaza IDs duplicados entre JARs. El host valida y compila las tablas antes de abrir el guardado. El [parche del cargador de datapacks](experiments/fabric-block-loot.patch) conserva esas tablas en memoria y las incorpora en cada recarga antes de aplicar los datapacks habilitados del mundo.

Se empaquetó la tabla original de amatista de Nullscape en un JAR de prueba con descriptor Fabric y nombre arbitrario. `run-content-aot` la cargó automáticamente sin crear un datapack en el guardado. La prueba con un cliente Fabric 26.3 obtuvo amatista en 7 de 48 intentos en el End al arrancar y en 2 de 48 tras `/reload`. En el Overworld obtuvo amatista en los 12 intentos de cada fase. Al habilitar un datapack del mundo que sustituía la tabla, se obtuvo diamante. Al desactivarlo, volvió a aplicarse el botín del JAR. El proceso del servidor arrancó con `PATH` vacío y no cargó `libjvm` ni `libjli`.

Una condición desconocida, un campo no admitido de `location_check` y una función de botín desconocida rechazaron el arranque antes de modificar el guardado.

### Botín de cofres y libros encantados desde JARs Fabric

El lector descubre tablas de cofres y de bloques en el registro compartido. Valida el contexto de la tabla y el host comprueba las referencias de encantamientos antes de abrir el mundo. El [parche para Pumpkin](experiments/java-enchant-randomly-loot.patch) resuelve las opciones de `enchant_randomly` por etiqueta o por ID, elige un nivel válido y guarda el encantamiento en el componente `stored_enchantments` del libro.

Se empaquetó sin editar `data/dream_shelter/loot_table/chests/treasure.json` del JAR publicado de The Dreaming Realm 1.4.1. El recurso tiene SHA-256 `35660b5fd304d1eff2163f1afde4151c693dd0ccae427e77dde427feb02d9f70`. En Fabric 26.3 y en Pumpkin, un cliente Fabric abrió un cofre que referenciaba la tabla. Ambos servidores entregaron objetos de la tabla y un libro con un nivel válido de la etiqueta `minecraft:on_random_loot`. Cada servidor conservó todas las ranuras al cerrar y volver a abrir el cofre y al reiniciar. El ensayo comprueba la validez y persistencia del resultado de cada servidor. Queda pendiente la paridad exacta por semilla.

El JAR de prueba se descubrió con un nombre arbitrario junto a SimpleJoinMessages. El proceso de Pumpkin cargó el ELF del plugin sin JVM y reutilizó la caché al reabrir con `PATH` vacío. Una variante que apuntaba a una etiqueta de encantamiento desconocida rechazó el arranque antes de crear el mundo.

## Recetas de fabricación desde JARs Fabric

El lector registra recetas con y sin forma de `data/<namespace>/recipe/` por su identificador de recurso. El [parche del host aislado](experiments/fabric-crafting-recipes.patch) reutiliza el gestor de recetas de Pumpkin para fabricar y sincronizar el recetario. Valida el resultado con el codificador Java 26.3 antes de abrir el mundo. Los datapacks instalados en el mundo tienen prioridad si declaran el mismo identificador.

Se empaquetó sin editar `data/dream_shelter/recipe/hover_boots.json` del JAR publicado de The Dreaming Realm 1.4.1. El recurso tiene SHA-256 `8f464b32de5158217e330e71ed2009801bbc217b5c11b52f5c6a10c993f67d69`. En Fabric 26.3 y en Pumpkin, un cliente leyó las botas en el recetario, usó una pluma y unas botas de netherita, y retiró la salida con Mayús + clic. Coincidieron el objeto, la cantidad, el nombre literal, el tinte, el adorno de esmeralda, la descripción con formato y los tres modificadores ocultos. Los dos servidores conservaron los mismos valores al reabrir el mundo.

Pumpkin descubrió el JAR con un nombre arbitrario y cargó SimpleJoinMessages sin JVM. Al reiniciar con `PATH` vacío reaprovechó el ELF del plugin. Una variante con material de adorno desconocido rechazó el arranque antes de crear el mundo.

### Sustitución de recetas de fabricación vanilla

Los IDs de las recetas vanilla se generan junto a sus definiciones. Una receta de fabricación cargada desde un JAR con el mismo ID ocupa su lugar en la búsqueda de resultados. El recetario Java muestra una sola entrada para ese ID y el servidor usa la definición efectiva cuando el cliente selecciona la receta. Una regresión verifica que reemplazar la receta del pan por otra con ingredientes distintos impide fabricar pan con los ingredientes anteriores y conserva la receta vecina del papel. [Parche del host aislado](experiments/java-crafting-recipe-overrides.patch)

Se cargaron los JAR originales de Crafting Refinements: Six Stairs 5.0 y Cheaper Lantern Recipe 1.0. El host leyó cien recetas. En Fabric 26.3 y Pumpkin, el cliente seleccionó ambas recetas en el recetario, colocó los ingredientes y recogió seis escaleras de roble a partir de seis tablones y dos faroles a partir de una cadena y una antorcha. El inventario conservó las cantidades tras reiniciar. Pumpkin ejecutó SimpleJoinMessages en el mismo proceso y reutilizó la caché con `PATH` vacío y sin JVM. [Artefactos fijados](../../worldgen-artifacts.lock)

### Etiquetas de ítems en recetas de JARs Fabric

El host carga `data/<namespace>/tags/item/` antes de validar las recetas. Usa el registro de ítems de Pumpkin para resolver miembros y referencias entre JARs. Las ampliaciones se propagan a las etiquetas vanilla que las referencian. Los miembros opcionales ausentes se omiten. Un miembro obligatorio ausente detiene el arranque e identifica el JAR y el recurso. El cliente Java recibe los mismos ingredientes en el recetario que consulta la fabricación. [Parche del host aislado](experiments/fabric-item-tags.patch)

El JAR original de RockQoL 2.1 para Minecraft 26.3 cargó cuatro etiquetas y nueve recetas junto a Six Stairs 5.0. Para el repetidor, los clientes conectados a Fabric 26.3 y a Pumpkin recibieron los mismos dos materiales para el centro (cobre o redstone) y las mismas diez variantes de piedra. En ambos servidores el cliente fabricó un repetidor con cobre, dos antorchas de redstone y tres bloques de granito pulido. También fabricó seis escaleras de roble. El inventario conservó ambos resultados al reiniciar. Pumpkin ejecutó SimpleJoinMessages y reabrió con su módulo en caché, `PATH` vacío y sin JVM. [Artefactos fijados](../../worldgen-artifacts.lock)

## Registros de relojes y líneas temporales desde JARs Fabric

El lector incorpora `world_clock`, `timeline` y `tags/timeline` con identificadores propios. El host valida referencias, periodos y pistas sincronizadas y conserva el orden de los miembros de las etiquetas anidadas. El [parche del host aislado](experiments/fabric-timeline-registries.patch) usa los IDs del registro de Pumpkin para generar los paquetes de configuración que lee el cliente Java 26.3.

Se empaquetaron sin editar los dos relojes, las dos líneas temporales y la etiqueta de The Dreaming Realm 1.4.1 en un JAR de ensayo con dos dimensiones planas. El SHA-256 del JAR publicado es `fb395d3bb845aab1471089b5014e4163e91a17e1d6ec19b025ae7dbe19e7caff`. El cliente se trasladó a ambas dimensiones en Fabric Loader 0.20.1 sobre Java 25 y en Pumpkin. Coincidieron los relojes asociados, el periodo de 20.000 ticks, el orden de la etiqueta y el color del cielo calculado por el cliente en cuatro instantes, incluido el inicio del siguiente periodo. La comparación se repitió tras reiniciar el mundo. En Pumpkin convivió SimpleJoinMessages y el servidor reabrió con la caché nativa, sin JVM.

El host rechazó un reloj ausente, un miembro de etiqueta desconocido y un color inválido antes de crear el mundo. La prueba fija los instantes en el cliente. Quedan el avance de los relojes personalizados por el servidor y su persistencia, el uso por comandos y las pistas de simulación.

## Etiquetas de bloques desde JARs Fabric

El host resuelve `data/<namespace>/tags/block/` junto con las etiquetas vanilla. Conserva los miembros existentes, combina aportes de varios JAR y sigue referencias a otras etiquetas, incluidas las dependencias del datapack base. El [parche del host aislado](experiments/fabric-block-tags.patch) incorpora esas dependencias al construir el binario y publica las ampliaciones en el registro dinámico que usa la sincronización con clientes. Los filtros de estructuras y de `/fill` consultan ese registro.

El ensayo empaquetó sin editar las 19 etiquetas de bloques del JAR publicado de Nullscape y añadió un segundo JAR con una etiqueta que referencia `minecraft:base_stone_overworld`. En Fabric 26.3, la piedra del End apareció en esa etiqueta vanilla, en su dependiente `minecraft:dripstone_replaceable_blocks` y en la etiqueta del segundo JAR. La piedra normal conservó su pertenencia. Sin esos JAR, la piedra del End quedó fuera de las tres. `/fill … replace #etiqueta` reprodujo el mismo resultado en el servidor, también después de `/reload`. El host arrancó con `PATH` vacío y sin cargar JVM.

Una prueba ejecutó `ForestRockFeature` sobre un chunk del End. La colocación sobre piedra del End falló con la etiqueta vanilla y produjo roca musgosa tras ampliar la etiqueta. También se verificó el filtro de estructura para la etiqueta derivada. Un ciclo, una referencia obligatoria ausente y `replace: true` rechazaron el arranque sin modificar el guardado.

## Funciones de datapack desde JARs Fabric

El lector descubre archivos `.mcfunction` y sus etiquetas, une comandos continuados con una barra invertida y resuelve referencias entre JARs. Conserva el orden de los miembros, evita ejecutar duplicados dentro de una etiqueta y omite los miembros opcionales ausentes. Rechaza ciclos, referencias obligatorias ausentes y `replace: true`. El [parche del host aislado](experiments/fabric-functions.patch) incorpora los cuerpos y las etiquetas al cargador nativo en el arranque y en `/reload`. El comando `schedule` usa el mismo analizador de nombres que `/function`.

Se empaquetaron sin editar la etiqueta de inicio original de Nullscape y sus funciones `setup`, `wait_for_player` y `toast`. Pumpkin creó los objetivos `tr.first` y `nullscape.temp`, programó `wait_for_player` y obtuvo `%USED = 2` al ejecutarla. La función programó después `toast`. La prueba se ejecutó sin jugadores, por lo que el aviso de esa función quedó sin destinatario. El comando para el objetivo con la estadística de minería de sculk sigue fuera del ejecutor.

Dos JARs adicionales verificaron el orden de las funciones de carga, la continuación de un comando y una etiqueta de tick que referencia una etiqueta de otro JAR. Los ticks siguieron incrementando el marcador después de `/reload`. Una llamada recursiva quedó limitada y el servidor siguió respondiendo. FreshGreeting se cargó desde su caché nativa, con `PATH` vacío y sin JVM.

### Funciones grandes de The Dreaming Realm

El lector admite hasta 128 KiB descomprimidos por archivo `.mcfunction`. Las pruebas cubren el límite exacto, el rechazo de un byte adicional y el límite de 16 KiB de las etiquetas de funciones JSON.

Se copiaron sin cambios `spirit:_/create` y `purgatory_spirit:_/create` del JAR publicado de The Dreaming Realm 1.4.1 a un JAR de prueba. Sus cuerpos ocupan 32.419 y 97.214 bytes. Fabric 26.3 y Pumpkin ejecutaron ambas funciones y crearon 19 entidades `block_display` y 145 `item_display`. Las dos raíces conservaron uno y cuatro pasajeros directos, respectivamente. Ambos servidores recuperaron los recuentos y las monturas tras reiniciar. Pumpkin reutilizó el módulo de SimpleJoinMessages con `PATH` vacío y sin JVM. [JAR publicado](https://modrinth.com/datapack/the-dreaming-realm/version/E84jRMEZ)

El inventario del JAR completo supera la lectura de las funciones largas, la tabla de tesoro, la receta de `Hover Boots`, los registros temporales, los atributos de los biomas y las tres configuraciones de árboles probadas. El lector admite los 16.457 bytes de `data/dream_shelter/worldgen/material_rule/dreaming/surface.json` con un límite de 64 KiB por regla descomprimida.

Los ajustes de ruido admiten el campo opcional `debug_functions` como metadatos. Fabric lo utiliza para mostrar muestras de densidad en la pantalla de depuración. Pumpkin conserva la misma huella de generación al cambiar esos metadatos y su pantalla de depuración aún carece de esas muestras. El inventario del JAR publicado supera los ajustes de las islas flotantes, las reglas de colocación probadas, el anegado jigsaw y los atributos de las camas y de luz. El inventario admite también la [configuración plana de Purgatorio](#estructuras-en-dimensiones-planas-de-fabric). Resuelve la [referencia vanilla de continentalidad](#funciones-climáticas-vanilla-en-jars-fabric) de las islas flotantes. Las [reglas vanilla de vetas](#vetas-de-mineral-en-jars-fabric) y las [condiciones de superficie](#condiciones-vanilla-de-superficie-en-jars-fabric) completan la validación de estos recursos. El [JAR original arranca y genera las dos dimensiones](#the-dreaming-realm-desde-el-jar-original).

### Condiciones vanilla de superficie en JARs Fabric

Las reglas de material pueden hacer referencia a las condiciones vanilla de suelo, techo y agua. También admiten un identificador de bioma o una lista, las bandas de terracota y los umbrales de ruido tridimensional. Se resolvieron las reglas vanilla de grava en suelo y piedra en techo, y las bandas de azufre y cinabrio. Los recursos del JAR conservan la precedencia sobre las referencias incorporadas. [Parche del host aislado](experiments/fabric-surface-conditions.patch)

El ensayo comparó 36 chunks por dimensión en cinco dimensiones de prueba con semilla 881. En seco, con agua poco profunda y con agua profunda, ambos servidores colocaron césped, calcita y arena, respectivamente, sobre la arcilla. También coincidieron las bandas de terracota y el ruido tridimensional de azufre y cinabrio. Coincidieron los identificadores en 2.046.832 posiciones de material después de excluir el área de la plataforma de `the_void` de Fabric. Pumpkin reabrió los mundos con SimpleJoinMessages en caché, `PATH` vacío y sin JVM.

### The Dreaming Realm desde el JAR original

El JAR publicado de The Dreaming Realm 1.4.1 tiene SHA-256 `fb395d3bb845aab1471089b5014e4163e91a17e1d6ec19b025ae7dbe19e7caff`. El lanzador lo detectó en `mods/`, junto a Fabric API 0.166.2 y SimpleJoinMessages 1.0 en `plugins/`. Pumpkin ejecutó las funciones de inicio que crearon los objetivos de sueño y combate. Generó las dos dimensiones desde el JAR y reabrió el mundo con `PATH` vacío y el plugin en caché. Se comprobó la ausencia de `libjvm` y `libjli` en los dos procesos nativos. [JAR publicado](https://modrinth.com/datapack/the-dreaming-realm/version/E84jRMEZ)

Con semilla 881 y 36 chunks por dimensión, el guardado de Purgatorio coincidió con Fabric 26.3 en los identificadores de los 83.083 bloques no vacíos de la muestra. En Dreaming se verificaron 176 posiciones de hierro, barreras y losas de la estructura principal. El conjunto del terreno de Dreaming tuvo 49.734 posiciones distintas, con diferencias visibles en musgo y follaje. El recuento de posiciones de ambos mundos de Pumpkin se mantuvo al reiniciar. El [ciclo de sueño](#regreso-a-la-cama-después-de-reiniciar) se verificó con un cliente Fabric. Se comprobó la aparición inicial de espíritus. Queda por verificar el combate completo.

### Entrada a Dreaming desde una cama

Un cliente Fabric 26.3 pulsó una cama normal en el Overworld con el JAR intacto de The Dreaming Realm 1.4.1. Su función de tick usó la estadística de sueño y el contador de juego para trasladar al jugador a Dreaming. Fabric y Pumpkin cambiaron al modo aventura y enviaron Salto mejorado VI y Caída lenta VI con icono y partículas ocultos. Al volver a entrar tras reiniciar, se recuperaron la dimensión, el modo y ambos efectos. Las dos mitades de la cama quedaron libres y el marcador `sleep` se conservó con valor 3. En Pumpkin, el cliente también recibió el saludo de SimpleJoinMessages en ambas conexiones. El servidor reabrió con `PATH` vacío, el ELF en caché y sin JVM.

El ejecutor de `execute as` conserva al jugador como fuente de `@s` durante un cambio de mundo. `gamemode` sin argumento de destino actúa sobre ese jugador. El servidor sincroniza los efectos activos con el cliente tras el traslado. Los efectos en NBT aceptan amplificadores de byte o entero y toman la visibilidad de partículas como valor inicial del icono cuando se omite ese campo. [Parche del host aislado](experiments/java-execute-as-world-transition.patch)

### Regreso a la cama después de reiniciar

Con el JAR original, el jugador durmió en una cama del Overworld y entró en Dreaming. Se guardó el mundo, se reinició el servidor y se reconectó el mismo jugador. Para acortar la espera, el ensayo fijó `dreaming_time` en 4999 y dejó que la función de tick original cruzara el umbral de 5000. Tanto Fabric 26.3 como Pumpkin mostraron el aviso de despertar, restauraron el modo supervivencia y trasladaron al jugador a la posición original de la cama, `(8.5, 101.5625, 7.5)`. El guardado confirmó que se retiró el maniquí, se quitó Salto mejorado y quedó Caída lenta V con icono y partículas ocultos. Pumpkin utilizó el artefacto en caché de SimpleJoinMessages con `PATH` vacío. Las comprobaciones de los mapas del proceso descartaron `libjvm` y `libjli`.

El almacenamiento de comandos conserva cada namespace en `world/data/<namespace>/command_storage.dat`, con la estructura NBT `DataVersion` y `data.contents` de Java 26.3. El guardado automático, `save-all` y el apagado escriben los namespaces modificados fuera del tick. La prueba encontró en esa ruta el UUID con el mismo tipo `IntArray` y valor que en el archivo del jugador. La función original pasó ese UUID al selector del maniquí por medio de una macro. El intérprete admite las tres matrices NBT tipadas con la sintaxis SNBT de Java. [Almacenamiento de comandos](experiments/java-command-storage-persistence.patch) · [Macros](experiments/fabric-function-macros.patch)

### Aparición de espíritus en Dreaming

Después de reabrir Dreaming con el mismo jugador, se fijó el contador en 399 para acortar la espera de la primera aparición. La función de tick del JAR intacto creó tres allays con la etiqueta `spirit` a menos de 64 bloques del jugador tanto en Fabric 26.3 como en Pumpkin. El allay más cercano tenía el efecto de invisibilidad según la consulta NBT durante ambas sesiones. El proceso Pumpkin reutilizó SimpleJoinMessages sin JVM. El drenaje de tiempo se comprobó con un segundo ensayo. La [recompensa de experiencia de Purgatorio](#experiencia-del-espíritu-de-purgatorio) tiene su propia comparación.

Con las tres entidades del JAR, se estabilizó la posición del jugador con una plataforma y se inmovilizó a los allays con `NoAI` y `NoGravity`. Cada servidor avanzó cinco ticks con `/tick step 5`. Se midió `dreaming_time` respecto de un objetivo de control con el mismo criterio `minecraft.custom:minecraft.play_time`. A 12 bloques, los espíritus no añadieron puntos. A un bloque, añadieron 150 en ambos servidores, 10 por espíritu y tick. El JAR se mantuvo intacto y la instancia Pumpkin volvió a usar SimpleJoinMessages sin JVM.

### Experiencia del espíritu de Purgatorio

Un cliente entró en Purgatorio con el JAR publicado. El ensayo invocó al espíritu mediante su función original, fijó la salud en ocho puntos y avanzó dos ticks para probar el umbral de derrota. Fabric 26.3 y Pumpkin excluyeron al husk de los selectores y guardaron exactamente 3.000 puntos de experiencia añadidos. Antes del cambio, Pumpkin todavía seleccionaba al husk durante la animación de muerte y ejecutaba la recompensa dos veces. Con la corrección, `@e` y `@n` consultan la salud de los seres vivos y respetan la retirada de las demás entidades. La regresión con un zombi de salud cero y un marcador comprueba ambos casos. [Parche del host aislado](experiments/java-live-entity-selectors.patch)

La prueba nativa reabrió con SimpleJoinMessages en caché, `PATH` vacío y sin JVM. La derrota también concede una [receta persistente](#desbloqueo-persistente-de-recetas-de-mods). Quedan pendientes los ataques y la entrada natural al encuentro.

### Desbloqueo persistente de recetas de mods

El recetario del jugador guarda las recetas conocidas y los avisos pendientes por ID en `recipeBook.recipes` y `recipeBook.toBeDisplayed`, con el formato de Java 26.3. Las recetas registradas por mods con un namespace propio pasan al recetario mediante `/recipe give` o un libro de conocimiento. El catálogo vanilla y las recetas de plugin sin nombre registrado conservan su visibilidad inicial. Al enviar una selección, el host conserva los IDs de visualización del catálogo completo. El cliente puede usar esos IDs para colocar ingredientes, marcar una receta como vista y quitarla del recetario.

Con el JAR intacto de The Dreaming Realm, el cliente Fabric 26.3 comprobó que `Hover Boots` estaba ausente antes de derrotar al espíritu de Purgatorio y que apareció al ejecutar la recompensa original. Tras reiniciar, el mismo jugador conservó el desbloqueo. Al seleccionar la receta en el recetario, el cliente colocó los ingredientes y obtuvo el mismo resultado con los cinco componentes en ambos servidores. `/recipe take` retiró la receta inmediatamente y otro reinicio confirmó su ausencia. Fabric y Pumpkin guardaron el mismo estado del ID en el NBT del jugador. Pumpkin coexistió con SimpleJoinMessages y reabrió con `PATH` vacío y sin JVM. Los [avances de receta de Craftable Coral Blocks](#avances-que-desbloquean-recetas-desde-jars-fabric) también utilizan ese recetario. [Parche del host aislado](experiments/java-dynamic-recipe-book.patch)

### Vetas de mineral en JARs Fabric

La regla `minecraft:ore_vein` admite expresiones de densidad, riqueza y huecos del relleno. Los grafos referenciados desde otro recurso se validan y forman parte de la huella del mundo. El compilador resuelve también por nombre las reglas vanilla de cobre y hierro y sus funciones de densidad. Pumpkin usa el generador aleatorio posicional del modo de ruido elegido y conserva la evaluación diferida de riqueza y relleno. [Parche del host aislado](experiments/fabric-ore-vein-material.patch)

Con la semilla 881, Fabric 26.3 y Pumpkin coincidieron en 20.936 y 20.700 posiciones de mineral de diamante, bloque de diamante y diorita de una regla propia en ruido moderno y heredado. Las reglas vanilla coincidieron en 19.501 y 10.049 posiciones de cobre, hierro, mineral en bruto y relleno en ambos modos. Se compararon 36 chunks por dimensión para la regla propia y 256 por dimensión para las dos reglas vanilla. El JAR de prueba tiene SHA-256 `2a308fe64a2e88c9db48e179a59b37f1690644f705bef477e28156c6ec1d1433`. Tras reabrir, Pumpkin conservó los bloques y reutilizó SimpleJoinMessages con `PATH` vacío y sin JVM.

### Funciones climáticas vanilla en JARs Fabric

El compilador resuelve por nombre las funciones vanilla de continentalidad, erosión, crestas, temperatura y vegetación de Overworld y las variantes de biomas grandes disponibles en el registro 26.3. Usa los desplazamientos de los ejes y la caché de cada función. Los recursos aportados por los JAR conservan la precedencia y las referencias que formen un ciclo se rechazan.

En un ensayo con semilla 881 y `legacy_random_source: false`, un generador usó `minecraft:overworld/continents` y otro incorporó su expresión original. Ambos produjeron las mismas alturas de piedra del End en 9.216 columnas, entre Y=73 y Y=80, en Fabric 26.3 y Pumpkin. Tras reiniciar, Pumpkin conservó las alturas y reutilizó SimpleJoinMessages con `PATH` vacío y sin JVM. La prueba cubre continentalidad en el modo de ruido moderno. El JAR completo de The Dreaming Realm usa la configuración de ruido heredada.

### Estructuras en dimensiones planas de Fabric

El generador de Pumpkin selecciona los conjuntos compatibles con el bioma cuando falta `structure_overrides`. Una lista vacía los desactiva y una lista con nombres limita la selección. Las regiones planas reutilizan la selección ponderada, las referencias entre chunks y la colocación de estructuras de Pumpkin. La altura de proyección se obtiene de las capas planas. Las piezas jigsaw se limitan por la altura física de la dimensión, que puede diferir del intervalo que usan los proveedores de altura. [Parche del host aislado](experiments/fabric-flat-structures.patch)

Se compararon los recursos originales de Purgatorio de The Dreaming Realm 1.4.1 en Fabric 26.3 y Pumpkin con la semilla 881. En 36 chunks coincidieron los estados normalizados de 72.407 bloques no vacíos, incluidos 57.119 bloques de la estructura en la muestra. El resultado se repitió con un conjunto explícito. Con una lista vacía o con un conjunto incompatible con el bioma se conservaron solo las capas de losa y agua. Los cuatro ensayos mantuvieron el resultado al reabrir el mundo con SimpleJoinMessages en caché, `PATH` vacío y sin JVM en Pumpkin. Las decoraciones de bioma, los lagos y la búsqueda de estructuras planas con `/locate` siguen pendientes.

### Reglas de camas por dimensión

El [parche del host aislado](experiments/fabric-bed-rules.patch) aplica reglas separadas para la cama normal y la de paja. El cargador valida el componente de texto, envía los atributos al cliente y conserva el formato de la regla de explosión admitido por los guardados anteriores. También conecta `nether_portal_spawns_piglin` al atributo de Pumpkin.

Se probaron los atributos originales de `dreaming.json` dentro de una dimensión de prueba con reloj y línea temporal del Overworld. Un cliente Fabric 26.3 recibió el mensaje «You can't sleep if you are dreaming» al usar una cama normal. A medianoche pudo dormir en una cama de paja y, al levantarse, el bloque quedó en el mundo y volvió a estar libre. El guardado conservó la cama. Se repitieron ambas interacciones al reiniciar en Fabric y en Pumpkin con SimpleJoinMessages en caché y sin JVM en el servidor. Queda probar la aparición de piglins y otras combinaciones de reglas de camas.

### Nivel de luz para la aparición de monstruos

`monster_spawn_light_level` acepta un entero o un proveedor de valores acotados entre 0 y 15. El adaptador conserva la representación original para guardar la configuración y sincronizarla con el cliente, y entrega el proveedor al motor para su comprobación de luz.

Se usó el proveedor uniforme original de `dreaming.json`, con valores entre 0 y 7. Un cliente Fabric 26.3 tomó 1.024 muestras con semilla 881 tras conectarse a cada servidor. Coincidieron los recuentos de los ocho valores antes y después de reiniciar, con SimpleJoinMessages en caché y sin JVM en Pumpkin. Queda comparar la aparición natural de monstruos bajo distintos niveles de luz.

## Reemplazo de biomas vanilla desde JARs Fabric

Un JAR de datos puede aportar una definición admitida para un bioma existente de `minecraft`. El [registro del host aislado](experiments/fabric-biome-replacements.patch) aplica la definición en el ID original, sincroniza su NBT con el cliente y calcula el orden de generación con sus nuevos elementos. Los biomas añadidos por mods siguen usando los IDs posteriores a los vanilla. El host rechaza los nombres vanilla desconocidos y los ciclos en el orden de generación antes de abrir el mundo.

Dos instancias con la misma semilla fijaron `minecraft:end_barrens` en el End. En la segunda, el lanzador descubrió un JAR que reemplazó su clima, color de agua y elementos de generación. Fabric 26.3 recibió el ID `17` en ambas instancias y los colores RGB `4159204` y `9995221`, respectivamente. Nueve chunks conservaron el nombre `minecraft:end_barrens` en Anvil. El reemplazo generó 144 bloques de roca musgosa en esos chunks. La instancia de control generó cero. El servidor funcionó sin JVM y coexistió con FreshGreeting.

El host reabrió el guardado con la misma definición. Cambiar el color de agua en una copia rechazó la apertura y conservó los hashes de sus 32 archivos.

## Audio y partículas ambientales de biomas Fabric

El lector admite los sonidos de bucle, ambiente ocasional y adicionales de `minecraft:audio/ambient_sounds`. También admite listas de partículas simples y el modificador `append` de `minecraft:visual/ambient_particles`. El host valida las referencias con los registros de Pumpkin y transmite los atributos originales en el NBT del bioma. El cliente evalúa los efectos ambientales.

Un JAR de prueba conservó los atributos de audio y partículas del bioma `nullscape:shadowlands` publicado. En un chunk del End con ese bioma, el cliente Fabric 26.3 confirmó el bucle `minecraft:ambient.warped_forest.loop`, el sonido ambiental ocasional `minecraft:ambient.soul_sand_valley.mood`, su sonido adicional con probabilidad `0.0111` y la partícula `minecraft:ash` con probabilidad `0.08`. El host funcionó junto a FreshGreeting con `PATH` vacío y sin JVM.

La prueba aisló los efectos ambientales de la aparición de criaturas y la decoración. Un sonido desconocido y una partícula que requiere parámetros rechazaron el arranque antes de modificar el guardado.

### Música y entorno visual de The Dreaming Realm

El lector conserva las pistas normal, creativa y submarina con sus intervalos y la opción de sustituir la música en curso. Reutiliza la validación de sonidos del host. Los atributos visuales admiten luz ambiental RGB, color de nubes ARGB y valores numéricos directos o con `override` para la altura de nubes y las distancias de niebla.

Se conservaron sin editar los atributos de audio y visuales de `cinnabar_plains` y `forsaken_grounds` de The Dreaming Realm 1.4.1. El JAR de ensayo colocó cada bioma en una dimensión plana y omitió su generación y reglas de aparición de criaturas. Al visitar ambos biomas en Fabric y Pumpkin, Minecraft Java 26.3 seleccionó `minecraft:music.overworld.cherry_grove` y `minecraft:music.overworld.deep_dark`, respectivamente. Coincidieron los intervalos de 12.000 a 24.000 ticks, los colores de las nubes y la luz ambiental, la altura de nubes de 232,33 y la niebla entre 0 y 200. La comparación se repitió después de reiniciar junto a SimpleJoinMessages, con caché nativa y sin JVM en el servidor Pumpkin. Un sonido inexistente rechazó el arranque antes de crear el mundo.

## Aparición de criaturas en biomas Fabric

El lector admite `minecraft:gameplay/natural_mob_spawns` con listas por categoría, pesos, tamaños de grupo constantes o uniformes y costes por entidad. El [registro del host aislado](experiments/fabric-biome-spawns.patch) prepara los pesos acumulados al arrancar. El generador consulta la misma lista para elegir una criatura y para comprobar que puede aparecer en el bioma. Los costes entran en el cálculo de densidad existente de Pumpkin.

La prueba del registro cubre los pesos `5:10` de la lista de fantasma y enderman de Shadowlands, sus tamaños de grupo y el coste del fantasma con presupuesto `0.12` y carga `1`. También verifica una entrada de peso cero y la conservación de los IDs de los biomas. Una entidad desconocida rechazó el arranque antes de modificar el mundo.

Con un cliente Fabric 26.3 conectado, una instancia fijó el bioma de prueba `nullscape:infestation` en el End. El JAR conservó las reglas originales de Infestation y Shadowlands y dejó fuera sus elementos de decoración personalizados. Pumpkin produjo endermitas de forma natural en Infestation. La instancia de control, con la misma semilla y `minecraft:end_barrens`, produjo endermans. Tras apagar los servidores, se contaron 11 endermitas en el guardado de Infestation y 13 endermans en el de control. Los dos perfiles ejecutaron FreshGreeting con `PATH` vacío y sin JVM.

El inventario del JAR publicado de Nullscape 2.0.1 supera el atributo de aparición.

## Funciones de densidad del namespace minecraft

El compilador puede resolver `worldgen/density_function` bajo cualquier namespace válido, incluido `minecraft`. Dentro de los generadores compilados a partir de JSON, las definiciones del JAR tienen prioridad sobre las funciones incorporadas con el mismo nombre. Las dependencias transitivas forman parte de la huella que el host guarda con el mundo. Los generadores vanilla precompilados siguen su propio grafo.

El archivo `minecraft:end/map_simple_terrain` de Nullscape añade un identificador al registro de Minecraft 26.3. En el JAR publicado, el generador del End selecciona `nullscape:noise_settings/final_density`. Para probar la función adicional se empaquetó su JSON intacto y se cambió solo la referencia a la función de densidad final en los ajustes del End del ensayo. El resto del grafo y las definiciones del ensayo anterior se reutilizaron.

Con la semilla `881`, el End de Pumpkin y el de Fabric 26.3 coincidieron en **196.606 estados de bloque** y **3.072 posiciones de bioma** de dos chunks completos. Se excluyeron los dos diamantes que colocó la prueba. El cliente recibió los chunks, con el primer bloque de aire en Y `231` y `40`, y recuperó los dos diamantes al reiniciar. FreshGreeting se reutilizó desde la caché con `PATH` vacío y sin JVM en el servidor.

Cambiar la función referenciada rechazó la apertura de una copia del mundo y conservó los hashes de sus 44 archivos. En ese ensayo, el inventario del JAR completo llegó a `data/minecraft/worldgen/structure_set/end_cities.json`.

## Conjuntos de estructuras en JARs Fabric

El cargador descubre `worldgen/structure_set` en los JAR de datos Fabric 26.3. El host admite conjuntos de dispersión aleatoria con estructuras que ya conoce Pumpkin. El registro permite sustituir una entrada vanilla y conserva su índice. El motor consulta ese registro al generar inicios y referencias, aplicar exclusiones y resolver `/locate`. Para resolver una colocación, `/locate` usa el proveedor de biomas de la dimensión, el muestreador de alturas de generación y el orden ponderado de los miembros del conjunto.

La prueba empaquetó el JSON original de ciudades del End de Nullscape 2.0.1 en un JAR mínimo con descriptor Fabric. El JSON cambia la separación y el espaciado de `11/20` a `18/26`. Fabric 26.3 de referencia recibió el mismo JSON como datapack. Con semilla `881`, `/locate` cambió sus resultados en los tres orígenes probados en ambos servidores. Con el reemplazo activo, dos pares de coordenadas coincidieron entre Fabric y Pumpkin. Desde `(2048, 1536)`, Fabric devolvió `(1312, 464)` y Pumpkin devolvió `(2560, 1328)`. También hubo discrepancias en los tres controles vanilla.

Un cliente Fabric entró en Pumpkin, recibió el saludo de FreshGreeting y viajó al chunk `(-126, 83)` del End. En el chunk completo guardado, los 887 bloques de púrpura y ladrillos de piedra del End de Fabric aparecieron en las mismas coordenadas en Pumpkin, que guardó 174 bloques adicionales de esos tipos. FreshGreeting se cargó desde la caché con `PATH` vacío y el servidor se ejecutó sin `libjvm` ni `libjli`.

El mundo volvió a abrir con el mismo JAR renombrado. Cambiar el espaciado o retirar el conjunto rechazó la apertura de una copia y preservó los hashes de sus 36 archivos. El inventario del JAR publicado de Nullscape supera ahora los JSON de conjuntos y se detiene en `data/nullscape/advancement/root.json`. Las estructuras propias de Nullscape y la paridad completa de generación siguen pendientes.

## Ensayo de actualización de Pumpkin

En un checkout aislado se combinaron Pumpkin `f38758a8654f891d66e15b30423951f1398da06e`, los registros dinámicos de la revisión `32831d67a` y los 33 parches de Hybrid. Después de regenerar los registros de bloques e ítems, pasaron las 21 pruebas de registro, incluido el guardado y la lectura NBT de un ítem dinámico. El host compiló y pasó sus 24 pruebas con los ajustes para el códec NBT, las vetas de mineral y el arranque de la versión nueva.

En un mundo nuevo se compilaron automáticamente los módulos de Clumps y FreshGreeting. Se reutilizaron con `PATH` vacío en el siguiente arranque. `/locate` encontró la ciudad del End en `(-2016, 1328)` en ambos arranques con el JSON de prueba de Nullscape. Un cliente Fabric 26.3 recibió el saludo del plugin y Clumps fusionó orbes de 3 y 7 XP. El cliente descartó el chunk central al entrar al End en un ensayo y lo cargó en otro.

Se abrió además una copia de un mundo creado por el host anterior con Clumps, Farmer’s Delight, Tech Reborn, Teleport Commands, HNoJoinMessage y CommandBlocker. Tras generar la caché con el compilador actual, se reutilizaron los once ELF en la segunda apertura. El cliente comprobó la olla guardada, el bloqueo de comandos sin privilegios y el acceso a casa y al punto de aparición. El servidor volvió a guardar el mundo sin cargar una JVM.

La traza del cliente mostró que una actualización de vista de la dimensión anterior podía llegar después del nuevo centro. Se protegieron las actualizaciones de vista, los movimientos del cliente y las entregas por lotes durante el cambio. La sonda esperó al chunk central y a la posición final en cada salto. En **48 cambios consecutivos** entre el Overworld y el End, el cliente aceptó todos los chunks centrales con cero descartes por distancia. La prueba cubrió transiciones secuenciales. Si coinciden dos cambios del mismo jugador, la transferencia en curso tiene prioridad.

El script de construcción fija `f38758a86` y aplica el [parche del host](experiments/upstream-f38758a86.patch) en un checkout aislado.

## Avances de ubicación en JARs Fabric

El lanzador descubre `data/<namespace>/advancement/` y valida los criterios antes de arrancar. El host resuelve IDs, etiquetas de biomas y padres, y añade los avances al árbol y los listeners que Pumpkin usa para otorgar y guardar el progreso. El contrato admite `minecraft:location` con un bioma o una etiqueta y una dimensión opcional, `minecraft:impossible`, grupos de criterios y recompensas de experiencia. Admite iconos de ítem y textos con `translate`. Las definiciones se cargan al iniciar el servidor.

En el ensayo se conservó intacto `data/nullscape/advancement/root.json` del JAR publicado de Nullscape 2.0.1. Un JAR de prueba fijó el End al bioma `nullscape:infestation` y la etiqueta del avance incluyó ese bioma. El selector comprobó que el avance seguía incompleto en el Overworld. Tras viajar al End, un cliente Fabric 26.3 recibió el avance «Desolation» y la partida guardó el criterio `nullscape`. En el segundo arranque, con el JAR de prueba renombrado y `PATH` vacío, se conservó la misma fecha de obtención y FreshGreeting reutilizó su módulo nativo. El proceso del servidor funcionó sin JVM.

En ese ensayo, el inventario del JAR completo de Nullscape llegó a la macro de `data/nullscape/function/link_rift/position_other_side.mcfunction`.

### Avances al entrar en estructuras

El criterio `minecraft:location` admite `structures` con un ID de estructura o una etiqueta incorporada. Se puede combinar con una dimensión o un bioma. Pumpkin consulta las piezas de la estructura en el chunk cargado, incluidos los mundos planos. [Parche del host aislado](experiments/fabric-structure-advancements.patch)

Un cliente 26.3 visitó una pieza jigsaw de prueba en una dimensión plana y en otra de ruido. En Fabric y Pumpkin, el avance siguió pendiente a ocho bloques y se concedió al entrar en la pieza. Los dos avances se conservaron tras reiniciar. Pumpkin ejecutó SimpleJoinMessages en la misma instancia y reutilizó su módulo nativo con `PATH` vacío y sin JVM.

El inventario de Aria Backrooms 1.1.0 cargó el criterio original de `hippocrates_1` y llegó al siguiente avance. Quedan las listas de estructuras y las etiquetas personalizadas para este criterio. [JAR y hash](../../worldgen-artifacts.lock)

### Avances por coordenadas en JARs Fabric

`minecraft:location_check` admite `position` con los ejes `x`, `y` y `z`. Cada eje puede exigir un valor exacto o un rango inclusivo con uno o ambos límites. Pumpkin evalúa la posición decimal del jugador junto con los filtros de dimensión, bioma y estructura que declare el avance. El cargador identifica el criterio al rechazar un rango invertido. [Parche del host aislado](experiments/fabric-position-advancements.patch)

Un cliente 26.3 recorrió dos dimensiones de prueba en Fabric y Pumpkin. Los avances siguieron pendientes con una coordenada fuera de rango y en la dimensión equivocada. Los dos servidores concedieron un avance en `(3.5, 21, -2.5)` y el otro en `(3.5, 22.5, -2.5)`. Ambos avances se conservaron tras reiniciar. Pumpkin ejecutó SimpleJoinMessages desde su caché nativa con `PATH` vacío y sin JVM.

Una variante del JAR de prueba añadió `minecraft:stepping_on` junto a `predicate` en `minecraft:location_check` y pidió un bloque de diamante bajo el jugador. Fabric 26.3 y Pumpkin concedieron el avance en las coordenadas esperadas aunque allí no había ese bloque. El lector de Pumpkin admite ese campo en la misma ubicación y conserva la validación de los filtros dentro de `predicate`.

El inventario del JAR original de Aria Backrooms pasa `outpost_1.json`. El siguiente avance, `colony_map.json`, combina un [filtro de datos personalizados](#avances-de-inventario-con-datos-personalizados) y una recompensa mediante función. [JAR y hash](../../worldgen-artifacts.lock)

### Avances de inventario con datos personalizados

`minecraft:inventory_changed` admite `predicates.minecraft:custom_data` como compuesto JSON o SNBT. El host prepara el compuesto al cargar el JAR. Pumpkin comprueba el ID, la cantidad y los campos NBT solicitados en la misma pila. La coincidencia admite campos extra y distingue los tipos NBT. Las recompensas y los callbacks se ejecutan después de liberar los bloqueos del inventario. [Parche del host aislado](experiments/fabric-custom-data-advancements.patch)

Un JAR de prueba reutilizó el criterio intacto de `colony_map.json` de Aria Backrooms y prescindió de su recompensa de función. Con un cliente 26.3, Fabric y Pumpkin dejaron el avance pendiente al recibir un mapa normal, papel con la marca o un mapa con una marca de valor o tipo distinto. Ambos concedieron el avance al recibir `filled_map[custom_data={colony_map:true,other_key:9}]`. El caso SNBT comprobó un compuesto anidado y una lista vacía. Los tres avances comprobados en el ensayo de reinicio se conservaron. Pumpkin ejecutó SimpleJoinMessages y reutilizó su módulo nativo con `PATH` vacío y sin JVM.

El inventario del JAR publicado supera `predicates.minecraft:custom_data`. El mismo avance usa una [función de recompensa](#funciones-de-recompensa-en-avances-fabric). [JAR y hash](../../worldgen-artifacts.lock)

### Funciones de recompensa en avances Fabric

El lector acepta `rewards.function` como identificador de una función de Minecraft. Al completar un avance, Pumpkin ejecuta su función en el sistema de comandos del servidor con `@s`, posición y dimensión del jugador, permisos de nivel 2 y salida silenciosa. Las recompensas pueden conceder otros avances después de que se libere el bloqueo del progreso. El host limita a ocho los niveles de recompensas anidadas. Una función ausente deja el avance concedido y genera un aviso. [Parche del host aislado](experiments/fabric-function-advancement-rewards.patch)

Un JAR de prueba combinó el criterio original del mapa de Aria Backrooms con una función de ensayo y otra recompensa encadenada. La función incrementó un marcador del jugador sin permisos de operador en el Nether a Y=74. Un mapa normal dejó el marcador intacto. Dos mapas marcados concedieron el avance una vez y el marcador del avance encadenado quedó también en uno. La prueba incluyó un avance con una función ausente y una recompensa con `stop`. Los servidores siguieron disponibles y conservaron el progreso y ambos marcadores tras reiniciar. Pumpkin reutilizó su módulo nativo de SimpleJoinMessages con `PATH` vacío y sin JVM.

El inventario del JAR publicado de Aria Backrooms pasa `colony_map.json` y llega a los [avances por cambio de dimensión](#avances-por-cambio-de-dimensión). [JAR y hash](../../worldgen-artifacts.lock)

### Avances por cambio de dimensión

El lector de Fabric admite `minecraft:changed_dimension` con origen `from` y destino `to` opcionales. Pumpkin evalúa los identificadores del traslado después de posicionar al jugador y liberar el bloqueo del cambio de mundo. El lector de dimensiones y sus tipos admite identificadores con puntos y rutas anidadas. [Parche del host aislado](experiments/fabric-dimension-change-advancements.patch)

Un cliente 26.3 recorrió `worlds:level_0.9` y `worlds:rooms/entry`, que compartían `worlds:types/shared.1`. Fabric y Pumpkin concedieron los cinco avances de prueba en las mismas transiciones. Llegar desde otro origen dejó pendiente el avance que exigía `worlds:rooms/entry`. Moverse dentro del mismo mundo y reaparecer tras morir en otro dejaron pendientes los criterios correspondientes. La función de llegada se ejecutó en la dimensión de destino a Y=74. Al reiniciar se conservaron los cinco avances y los dos marcadores de recompensa siguieron en uno. Pumpkin reutilizó SimpleJoinMessages con `PATH` vacío y sin JVM.

En Fabric la reaparición usó `immediate_respawn`. En Pumpkin el cliente pulsó el botón de reaparición, porque el ajuste durante la partida dejó visible la pantalla de muerte en el ensayo.

El inventario del JAR íntegro de Aria Backrooms supera `enter_check/level_0.9.json` y llega a los [avances de combate](#avances-al-dañar-entidades). [JAR y hash](../../worldgen-artifacts.lock)

### Avances al dañar entidades

El lector admite `minecraft:player_hurt_entity` con un filtro `minecraft:entity_properties` para la víctima (`this`). `minecraft:entity_type` acepta un ID, una lista de IDs o una etiqueta de entidades incorporada. Los filtros de daño aceptan `blocked` y valores exactos o rangos inclusivos para `dealt` y `taken`. El motor usa el tipo de la víctima y el daño del evento de combate. [Parche del host aislado](experiments/fabric-attack-advancements.patch)

Un JAR de ensayo usó el formato del criterio de Aria Backrooms con entidades vanilla. En Fabric y Pumpkin 26.3, el daño sin jugador no concedió el avance y golpear a la oveja dejó pendiente el criterio del cerdo. Un golpe de 3 concedió el avance por tipo de víctima y dejó pendiente el filtro de daño. Un golpe de 5 al cerdo con armadura concedió el avance que requería `taken: 5`, con el valor previo a la reducción por armadura. El husk coincidió con `#minecraft:undead`. Tras reiniciar, se conservaron cuatro avances y su función de recompensa había incrementado el marcador una sola vez. Pumpkin reutilizó SimpleJoinMessages sin JVM.

El inventario del JAR publicado de Aria Backrooms supera el criterio de ataque de `empress_deathmoth`. La prueba de combate usa entidades vanilla. Queda cargar y ejercitar las entidades definidas para Filament por el JAR original. [JAR y hash](../../worldgen-artifacts.lock)

### Avances por muerte de entidades

El lector admite `minecraft:player_killed_entity` con filtros por tipo de víctima y por bioma o dimensión de la víctima y del jugador. Los filtros de tipo usan IDs, listas de IDs o etiquetas de entidades incorporadas. Los filtros de bioma consultan también las etiquetas aportadas por los JAR. Pumpkin concede el avance al jugador que recibe el crédito de la muerte, con independencia de qué causó el golpe final. [Parche del host aislado](experiments/fabric-kill-advancements.patch)

Un cliente 26.3 recorrió dos dimensiones planas de prueba. En Fabric y Pumpkin, una oveja muerta por daño sin jugador no concedió el avance, y una araña de cueva en la dimensión equivocada dejó pendientes los filtros de ubicación. Dañar a un cerdo no concedió el avance hasta que el animal murió por daño ambiental con el crédito aún asignado al jugador. En la segunda dimensión, los filtros coincidieron con la araña de cueva en la etiqueta de bioma del JAR y con el husk en `#minecraft:undead`. Tras reiniciar, se conservaron los cinco avances y el marcador acreditó una sola ejecución de la recompensa. Pumpkin reutilizó SimpleJoinMessages con `PATH` vacío y sin JVM.

El inventario del JAR íntegro de Aria Backrooms lee los criterios de muerte y los [avances de botín de contenedores](#avances-al-generar-botín-de-contenedores). Siguen pendientes las entidades de Filament y las etiquetas personalizadas de entidades. [JAR y hash](../../worldgen-artifacts.lock)

### Avances al generar botín de contenedores

El criterio `minecraft:player_generates_container_loot` compara el ID de la tabla que genera el contenedor con uno o varios IDs declarados en `loot_tables`. Reutiliza el disparador de Pumpkin al desempacar el botín, por lo que volver a abrir el mismo cofre conserva su inventario. El cargador descubre las tablas mediante `data/<namespace>/loot_table/<ruta>.json`, con o sin carpetas. Admite `block`, `chest` y `entity` como tipos explícitos y también tablas sin `type`. [Parche del host aislado](experiments/fabric-container-loot-advancements.patch)

Un cliente de Minecraft 26.3 abrió dos cofres en Fabric y en Pumpkin. El JAR de ensayo incluía la tabla original `backrooms:chest/cannibal_vending_machine`, su criterio de avance y una recompensa de marcador para contar las ejecuciones. La tabla original llenó las 27 ranuras con carne podrida en ambos servidores. Una tabla de control en la raíz del registro entregó una esmeralda y activó el criterio con lista, mientras el avance de la máquina seguía pendiente. Al reabrir el cofre y al reiniciar se conservaron el inventario, el avance y una sola ejecución de la recompensa.

En el arranque inicial y tras el reinicio, el proceso de Pumpkin tenía el módulo nativo de SimpleJoinMessages cargado y carecía de `libjvm` y `libjli`. El registro confirmó la compilación en el primer arranque y la reutilización en el segundo.

El inventario del JAR original de Aria Backrooms supera el disparador de los tres avances de botín. El siguiente rechazo se produce en `conditions` de un avance `minecraft:tick`, en `data/backrooms/advancement/entities/window.json`. [JAR y hash](../../worldgen-artifacts.lock)

### Avances condicionados por el progreso en cada tick

El disparador `minecraft:tick` admite el predicado `minecraft:type_specific/player` con requisitos sobre la finalización de otros avances o sobre criterios individuales. Pumpkin evalúa los requisitos del mismo disparo con el progreso del jugador anterior a la concesión. Un avance o criterio desconocido hace fallar el requisito, incluso cuando el valor esperado es `false`. [Parche del host aislado](experiments/fabric-tick-progress-advancements.patch)

El JAR de ensayo conservó byte por byte el avance `backrooms:entities/window` del JAR publicado de Aria Backrooms 1.1.0. Un cliente en Fabric 26.3 y en Pumpkin observó que completar `backrooms:entities/occupied_window` concedía el avance original. Casos adicionales verificaron el tick sin filtro, el progreso parcial, la finalización, los requisitos simultáneos y los identificadores o criterios ausentes. El avance original y el contador de una recompensa encadenada persistieron al reiniciar. El proceso Pumpkin cargó el módulo nativo de SimpleJoinMessages durante los dos arranques sin `libjvm` ni `libjli`. [JAR y hash](../../worldgen-artifacts.lock)

El desafío principal del JAR íntegro ocupa 83.692 bytes. El lector admite ahora hasta 128 KiB descomprimidos por avance, con pruebas en el límite exacto y un byte por encima. El inventario del JAR continúa hasta `data/backrooms/advancement/main/progress/furnace.json`, cuyo criterio de inventario exige que el jugador esté en un bioma de la etiqueta `#backrooms:backrooms`.

### Avances de inventario con ubicación del jugador

El disparador `minecraft:inventory_changed` admite un filtro `location_check` por bioma, etiqueta de bioma y dimensión. El servidor evalúa la ubicación solo después de que el inventario satisfaga los filtros de objetos, incluidos los de `custom_data`. Reutiliza la consulta de bioma de los disparadores de combate. [Parche del host aislado](experiments/fabric-inventory-location-advancements.patch)

Un JAR de ensayo conservó el avance de horno original de Aria Backrooms 1.1.0 y aportó una etiqueta de bioma adaptada a tres dimensiones de prueba. En Fabric 26.3 y Pumpkin, el horno no concedió el avance en la dimensión de llanura y sí lo concedió en el bosque. Un segundo avance distinguió dos dimensiones de bosque y rechazó hornos con datos incorrectos. Ambos avances y una sola ejecución de la recompensa persistieron tras reiniciar. Pumpkin cargó el módulo nativo de SimpleJoinMessages en ambos arranques sin `libjvm` ni `libjli`. [JAR y hash](../../worldgen-artifacts.lock)

El inventario del JAR íntegro supera el avance de horno. Se detiene en `data/backrooms/advancement/objects/void_stone.json`, que usa un predicado de bloque bajo el jugador para el bloque `backrooms:void_stone`, definido por Filament.

La referencia Fabric 26.3 cargó el JAR íntegro con Fabric API 0.166.2, Filament 1.8.12 y Polymer 0.18.7. En `backrooms:level_0` se colocó el bloque `backrooms:void_stone` en `8 60 8`. La comprobación del identificador pasó antes de guardar y después de reabrir el mismo mundo. Este resultado fija el comportamiento de referencia para el registro y la persistencia nativos de los bloques Filament. [Versiones y hashes](../../worldgen-artifacts.lock)

#### Bloques de Filament en el guardado y en el cliente

En la referencia con el JAR íntegro de Aria Backrooms, un cliente Fabric 26.3 sin Filament ni Polymer entró en `backrooms:level_0`. Las comprobaciones de servidor por ID, la lectura de la paleta Anvil y la lectura del inventario guardado confirmaron los nombres originales. El cliente recibió estas representaciones tanto en el primer acceso como después de reiniciar el servidor.

| Recurso del servidor | Representación observada en el cliente |
| --- | --- |
| `backrooms:void_stone`, bloque en `8 60 8` | `minecraft:note_block[instrument=basedrum,note=3,powered=false]`, estado 737. |
| `backrooms:level_5_window`, bloque en `10 60 8` | `minecraft:note_block[instrument=harp,note=15,powered=false]`, estado 711. |
| `backrooms:void_stone`, una unidad en `hotbar.0` | `minecraft:paper` con modelo de ítem `backrooms:void_stone` y nombre `item.backrooms.void_stone`. |

El contrato nativo requiere conservar los IDs de Filament en la simulación y el guardado, y proyectar los estados y componentes al protocolo Java para un cliente sin esos mods. Los números de la tabla son observaciones de este conjunto de JAR. La prueba nativa debe verificar la asignación con el conjunto instalado, tanto al enviar chunks como al actualizar bloques e inventario. Queda comprobar el paquete de recursos que aporta los modelos y texturas. [Versiones y hashes](../../worldgen-artifacts.lock)

#### Bloques completos de Filament sin JVM

El lector acepta `filament/block/` de Filament 1.8 con sus modelos, tipos de modelo, propiedades y los comportamientos `filament:horizontal_facing` y `filament:flammable`, y rechaza campos y comportamientos desconocidos. El host registra cada definición como bloque dinámico de Pumpkin con su dureza, resistencia, herramienta, luz, oclusión, colisión, etiquetas, tabla de botín, sonido y color de `block_base`. La orientación se coloca con la dirección opuesta a la del jugador y la inflamabilidad usa las probabilidades de fuego de Pumpkin. La resistencia negativa se limita a cero, como en `Properties::explosionResistance` de vanilla.

El host reproduce la asignación de Polymer 0.18.7. Filament registra los bloques en orden de recurso y pide un estado vanilla por modelo. Los modelos iguales comparten estado y los estados sin modelo se muestran como `test_block[mode=fail]`. Filament copia cada documento en un `java.util.HashMap`, así que el orden de las peticiones dentro de un bloque es el de iteración de ese mapa y no el del JSON. El host replica `String.hashCode` y el orden de los cubos del mapa. El motor recibe la tabla de proyección tras cerrar el registro y la aplica a la paleta de los chunks, a las actualizaciones de uno o varios bloques y a los eventos de rotura y cepillado. La paleta global del cliente se dimensiona con los estados vanilla cuando todos los dinámicos tienen proyección. Los estados sin proyección, como los de mods instalados en el cliente, se envían sin cambios. [Parche del host aislado](experiments/fabric-filament-blocks.patch)

El JAR de ensayo contiene los 47 bloques originales de Aria Backrooms 1.1.0 de tipo `full_block`, copiados byte a byte. [Artefacto fijado](../../worldgen-artifacts.lock) La referencia cargó el JAR con Fabric 26.3, Filament 1.8.12 y Polymer 0.18.7. En ambos servidores se colocaron `void_stone`, `level_5_window`, `level_0_carpet` y `level_0_light` orientado al norte, al oeste y al este. Un cliente Fabric 26.3 sin Filament ni Polymer leyó los estados recibidos.

| Bloque del servidor | Estado recibido por el cliente, igual en Fabric y Pumpkin |
| --- | --- |
| `backrooms:void_stone` | 737, `note_block[instrument=basedrum,note=3,powered=false]` |
| `backrooms:level_5_window` | 711, `note_block[instrument=harp,note=15,powered=false]` |
| `backrooms:level_0_light[facing=north]` | 703, `note_block[instrument=harp,note=11,powered=false]` |
| `backrooms:level_0_light[facing=west]` y `[facing=east]` | 704, `note_block[instrument=harp,note=12,powered=true]` |
| `backrooms:level_0_carpet` | 702, `note_block[instrument=harp,note=11,powered=true]` |

Los dos primeros coinciden con la observación anterior del JAR íntegro. Las comprobaciones de servidor por ID y propiedad pasaron antes de guardar y al reabrir el mismo mundo en los dos servidores. Pumpkin ejecutó SimpleJoinMessages con la caché nativa compilada y después reutilizada, con `PATH` vacío y sin `libjvm` ni `libjli`.

Quedan las propiedades `allows_spawning`, `push_reaction`, `is_suffocating`, `redstone_conductor`, `solid` y `show_break_particles`, que el registro dinámico de Pumpkin todavía no expresa.

#### Barrotes de Filament en el cliente

El adaptador deriva los 32 tipos de modelo de barrotes de las cuatro conexiones y la propiedad `waterlogged`. Usa los estados de las cuatro variantes de cobre encerado en el orden de Polymer 0.18.7. Una prueba comprueba que cada estado se asigna a un único tipo.

Un primer JAR de ensayo conservó el modelo y las cuatro orientaciones de los barrotes originales de Aria Backrooms. Fabric y Pumpkin enviaron el estado 9871 hacia el norte y el sur y el 9866 hacia el este y el oeste, con el mismo ID del bloque guardado al reabrir el mundo.

#### Comandos de proximidad de Filament

El lector admite `filament:area_execute` con radio, activación e intervalo escalares. El host mantiene un índice de bloques con este comportamiento por mundo y chunk activo. Al activarse un chunk, consulta sus paletas y recorre únicamente las secciones que contienen algún bloque relevante. Actualiza el índice al colocar o sustituir un bloque. En el tick consulta los jugadores dentro del volumen y despacha los comandos con el jugador como `@s`. Los comandos pasan por el ejecutor de Pumpkin y pueden reanudarse en su tick. [Parche del host aislado](experiments/fabric-block-tick-extension.patch)

El JAR de ensayo conservó byte por byte los barrotes y el avance original de Aria Backrooms 1.1.0. Fabric 26.3 y Pumpkin comprobaron que el avance se mantiene revocado fuera de la altura del volumen y que se concede al acercarse. Tras reabrir el mundo, ambos conservaron los estados de bloque y el avance, y volvieron a concederlo al revocarlo en la zona de proximidad. Pumpkin reutilizó SimpleJoinMessages con `PATH` vacío y sin bibliotecas JVM.

Otro JAR comprobó la entrada, la repetición y la salida con contadores y un bloque distinto. La lista de entrada prevaleció sobre el comando individual. El comando repetido comprobó el bloque en las coordenadas relativas de `at_block`, y el contador dejó de subir tras salir. Fabric y Pumpkin coincidieron también después de reiniciar.

Quedan los parámetros dependientes de propiedades del bloque y el filtro de permisos de Filament. [JAR y hash](../../worldgen-artifacts.lock)

#### Ventana de Filament colocada desde el cliente

El host registra desde el JAR decoraciones de un solo bloque con tamaño explícito y presentación `fixed`. Guarda la orientación y la cara de montaje en el estado del bloque. En un chunk activo, el protocolo muestra aire o agua, y Pumpkin crea un `item_display` y una entidad de interacción. El guardado conserva el bloque, y los elementos de presentación se reconstruyen al activar el chunk. Los ataques al área de interacción pasan por el manejador de rotura de Java y ejecutan el comando de `break_execute` al romper el bloque. [Parche del host aislado](experiments/fabric-decoration-visuals.patch)

Una prueba usó la definición de `dying_window` y el avance de rotura originales de Aria Backrooms. La función de proximidad se sustituyó por un contador para comprobar su ejecución. Un cliente 26.3 colocó la ventana sobre piedra y, tras reiniciar, Fabric y Pumpkin mostraron un solo `item_display` de papel con el modelo `backrooms:dying_window` y una zona interactiva de 1 × 2. El contador volvió a aumentar. Al atacar la zona, ambos concedieron el avance y retiraron la ventana y las dos entidades de presentación. Pumpkin ejecutó SimpleJoinMessages sin JVM.

El ensayo cubre la colocación sobre el suelo y el guardado de cada servidor. Quedan las pruebas de pared, techo y agua, las interacciones propias de la ventana y el paquete de recursos. [JAR y hash](../../worldgen-artifacts.lock)

#### Contenedores en decoraciones de Filament

El adaptador lee el nombre y el tamaño de `container` desde el JAR. Cuando faltan el tamaño visual y el modo de presentación, aplica la zona de interacción y el modo `fixed` por defecto de Filament. Un clic Java sobre la zona abre el menú de inventario de Pumpkin. El servidor conserva las ranuras en el bloque, bajo `Container.Items`, y reconstruye el inventario al cargarlo. El envío del chunk omite la entidad interna cuando el protocolo muestra el bloque como aire o agua. Admite la cuadrícula de una a seis filas y el menú de cinco ranuras. [Parche del host aislado](experiments/fabric-decoration-containers.patch)

Un JAR de ensayo conservó el archivo original de `backrooms:item_returner`. El cliente 26.3 colocó la decoración, abrió «Inventory Return» y movió 11 diamantes a la última de sus 54 ranuras. En Fabric y Pumpkin, al reabrir el mismo mundo, el menú conservó el nombre, las seis filas y los 11 diamantes en esa ranura. Pumpkin ejecutó SimpleJoinMessages sin JVM.

Quedan las opciones avanzadas de Filament, como la paginación, la transferencia de contenido al recoger el bloque y las animaciones. [JAR y hash](../../worldgen-artifacts.lock)

#### Asientos de Filament desde el JAR

El lector admite `block_resource` cuando comparte el único modelo `default` con `item_resource`. Lee el desplazamiento y la orientación de cada asiento declarado en `filament:seat`. La interacción usa el punto del clic para elegir el asiento disponible más próximo. El adaptador monta al jugador mediante los eventos y paquetes de Pumpkin y retira la entidad temporal al desmontar o al desaparecer la decoración. El guardado del jugador omite esa montura temporal. [Parche del host aislado](experiments/fabric-decoration-seats.patch)

El ensayo extrajo el archivo original de `backrooms:manilla_room_chair` del JAR de Aria Backrooms. Fabric 26.3 y Pumpkin enviaron al cliente el mismo modelo de papel y el mismo punto de montaje, en `(8.5, 201.45, 8.5)` con orientación de 0 grados. Se verificó sentarse, desmontar y volver a sentarse antes y después de reabrir el mundo. Pumpkin ejecutó el módulo nativo de SimpleJoinMessages y reutilizó la caché con `PATH` vacío. Se comprobó la ausencia de `libjvm` y `libjli` en ambos arranques de Pumpkin y de `RootVehicle` en el archivo de guardado del jugador. [JAR y hash](../../worldgen-artifacts.lock)

En Pumpkin, sustituir la silla por aire con `setblock` liberó al jugador. En la referencia Fabric, ese comando dejó al jugador sentado en la entidad temporal.

Quedan por comprobar con cliente las decoraciones con varios asientos y la colocación en pared y techo.

#### Modo de presentación sobre estante

El adaptador lee `properties.display` desde el JAR. Para `on_shelf` envía el modo Java 26.3 correspondiente y aplica la escala declarada sin los desplazamientos y giros del modo `fixed`. Fabric y Pumpkin mostraron al cliente `backrooms:manilla_room_chair_sideways` con el mismo modelo, modo `ON_SHELF`, traslado local cero y escala `(1, 1, 1)`, también después de reiniciar. Pumpkin cargó SimpleJoinMessages en ambos arranques y reutilizó el módulo nativo sin JVM.

#### Huella de las decoraciones de varios bloques

El lector expande las cajas enteras de `blocks` en posiciones relativas. Reserva el índice 0 para el origen y conserva los índices al girar la huella en las cuatro orientaciones horizontales. Rechaza cajas solapadas, dimensiones fraccionarias, huellas sin origen y conjuntos que excederían la capacidad del registro de estados. Las pruebas ejercitan una huella asimétrica y comprueban los desplazamientos de cada bloque.

El análisis del JAR íntegro de Aria Backrooms lee la huella declarada en `vending_machine.json`. [JAR y hash](../../worldgen-artifacts.lock)

El host aislado ya dispone de una operación de sustitución conjunta. Comprueba los estados de todos los destinos y mantiene cargados los chunks hasta terminar la escritura. Una discrepancia deja los bloques intactos. Las pruebas de chunks verificaron dos operaciones concurrentes sobre las mismas posiciones, el mapa de alturas y la caché de ticks aleatorios. La prueba en el mundo de Pumpkin también comprobó que un destino en un chunk sin cargar deja el otro destino intacto. Los efectos del mundo se notifican después de liberar los bloqueos. [Parche del host aislado](experiments/fabric-atomic-block-replacement.patch)

Las suites del motor pasaron 313 pruebas de `pumpkin-world` y 883 de `pumpkin-core`. En la regresión, el cliente recibió el modo `on_shelf` en el primer arranque. Tras reiniciar, la comprobación por consola encontró la decoración guardada y el servidor reutilizó el ELF de SimpleJoinMessages sin JVM. La comprobación gráfica del reinicio quedó pendiente por un fallo de SDL al abrir la pantalla virtual.

#### Decoraciones de varios bloques en Pumpkin

El adaptador usa la escritura conjunta al colocar o romper la decoración. Cada bloque conserva su índice de parte en la paleta Anvil. El índice y la orientación identifican la posición del origen. El origen mantiene un solo inventario y un solo `item_display`, y los clics sobre cualquier parte abren ese inventario. El protocolo muestra barreras y proyecta el estado de agua de cada bloque. [Parche del host aislado](experiments/fabric-decoration-parts.patch)

La referencia Fabric usó la definición original de la máquina. El ensayo nativo conservó la huella original y redujo la configuración del contenedor a nombre y tamaño. En ambos, el cliente 26.3 observó el rechazo con el destino superior ocupado, abrió el inventario de 54 ranuras desde ambas partes y recuperó 11 diamantes de la ranura 53 después de reiniciar. Romper la parte superior retiró los dos bloques. En otro ensayo nativo, la parte superior conservó `waterlogged=true` al reabrir el mundo y devolvió el agua al romperla. Se inspeccionaron los dos índices guardados y la única entidad de bloque en Anvil. SimpleJoinMessages coexistió durante ambos arranques nativos y se comprobó la caché caliente sin JVM.

La prueba con cliente cubre una huella vertical dentro de un chunk. Las pruebas de escritura conjunta cubren los límites de chunk. Quedan las decoraciones de varios bloques con asientos o `break_execute` y las modificaciones por comandos o vecinos cuando otra parte está descargada.

#### Configuración original del contenedor de Filament

El adaptador lee el prefijo de título, la preferencia por el nombre del objeto colocado y las opciones de consumo de la interacción, tolvas y goteros e ira de piglins. La automatización y los clics resuelven el mismo inventario del bloque de origen. Para `anger_piglins`, Pumpkin busca piglins cercanos en reposo que puedan ver al jugador. Guarda la memoria de ira con su caducidad y reutiliza el selector de objetivos del motor y su evento de plugins. [Parche del host aislado](experiments/fabric-decoration-container-options.patch)

Se extrajo `vending_machine.json` sin modificar ni un byte. En Fabric 26.3 y Pumpkin, un cliente con casco de oro abrió el contenedor mientras un piglin cercano estaba en calma. Ambos servidores registraron `minecraft:angry_at` tras el clic. Una tolva colocada sobre la parte superior insertó una esmeralda en el inventario principal. [JAR y hash](../../worldgen-artifacts.lock)

Tras reiniciar, ambas partes abrieron el mismo inventario de 54 ranuras y conservaron los 11 diamantes de la ranura 53. Romper la parte superior retiró ambos bloques. Pumpkin reutilizó el módulo nativo de SimpleJoinMessages con `PATH` vacío. El ensayo comprobó la ausencia de `libjvm` y `libjli` en los dos arranques.

Quedan los contenedores con `purge` o `can_pickup` activados, las animaciones y el formato de texto de Filament.

#### Entidades y recursos de animación de Filament

El lector de JAR recoge las entidades por su ID declarativo. Conserva el tipo visible, las dimensiones, los atributos, la categoría, las metas, los sonidos y las referencias de animación. Indexa los archivos de modelo por namespace y nombre base, y conserva la entrada física del JAR seleccionada por el overlay. El inventario detecta definiciones duplicadas. Un JAR de ensayo con los recursos originales permitió inventariar las 37 entidades y 29 modelos. Las 32 declaraciones de animación apuntaron a un modelo presente.

En Fabric 26.3, el JAR íntegro registró `backrooms:basic_dunk`. Un cliente comprobó que, al volver a abrir el mundo, la entidad conservó 10 puntos de salud, alcance de seguimiento 25, velocidad 0,2 y daño de ataque 5. Antes y después del reinicio, el cliente recibió el mismo `block_display`, siete `item_display` con los mismos identificadores de modelo, una entidad `interaction` y un slime invisible.

El motor aislado admite un registro de tipos dinámicos con namespace. `/summon`, los selectores por tipo y la carga de NBT consultan el mismo ID persistente. Los paquetes de aparición Java usan el tipo vanilla que se declare para el cliente. La tabla vanilla y sus IDs conservan su orden. [Parche del motor aislado](experiments/dynamic-entity-types.patch)

La prueba de integración invocó `fixture:pig` con `/summon`, lo encontró con `execute if entity` y lo reconstruyó a partir de NBT con el mismo ID y UUID. El paquete Java usó el ID vanilla del cerdo. La prueba del registro también comprobó que dos tipos de distinto namespace tienen IDs internos distintos y que las búsquedas numéricas de red rechazan esos IDs internos. Los casos existentes de `/summon cat` y de invocación con NBT siguieron pasando.

El host lee el descriptor del JAR, registra una fábrica y crea la entidad en Rust. Parte de los atributos de `LivingEntity.createLivingAttributes` de Minecraft 26.3 y del alcance base 16 de `Mob.createMobAttributes`. Aplica las modificaciones del JSON y traduce las metas admitidas a la IA de Pumpkin. El perfil experimental admite `block_display` como tipo visible. Avisa cuando el modelo necesita animación y da un error con el JAR y el ID si la declaración pide una meta o propiedad fuera del contrato. [Parche del motor aislado](experiments/filament-entity-factory.patch)

Un JAR de ensayo, renombrado y con el JSON, el blueprint y la textura originales del Dunk, arrancó mediante `run-content-aot` con SimpleJoinMessages. El mundo recuperó el ID, el UUID, `NoAI`, la salud 10 y los valores base originales de salud 10, alcance 25, velocidad 0,2 y daño 5. En el segundo arranque, el plugin reutilizó el ELF con `PATH` vacío. Los mapas de memoria del servidor confirmaron la ausencia de `libjvm` y `libjli` en ambos arranques. El script acepta los JAR publicados o los descarga por su hash fijado y construye el JAR de ensayo. [Prueba reproducible](../../benchmarks/filament_entity.py) · [JAR y hash](../../worldgen-artifacts.lock)

Un cliente Java 26.3 recibió la misma entidad principal `block_display` que en Fabric, en la misma posición antes y después del reinicio. Quedan los siete elementos del blueprint, las entidades auxiliares de interacción, las animaciones y el paquete de recursos. El ensayo fija `NoAI` para medir la persistencia. La comparación del comportamiento de las metas en movimiento sigue pendiente. La tabla de botín se excluyó del JAR de ensayo y depende de otros ítems originales. El inventario del JAR completo avanza a `data/backrooms/filament/item/blue_almond_water.json`.

#### Estados de los 88 bloques de Aria Backrooms

El registro usa los tipos de modelo de Polymer para enredaderas, hojas, cadenas, faroles, trampillas y sensores. Obtiene sus IDs del registro de Minecraft 26.3. Cuando una definición es virtual, comparte el estado vacío del tipo. Las enredaderas virtuales usan el último estado disponible de `twisting_vines` y los modelos visibles se asignan desde el principio de la lista.

Un JAR de ensayo conservó los 88 archivos de bloque originales, incluidos los barrotes con sus comandos de proximidad. Un cliente 26.3 sin Filament ni Polymer verificó 101 estados, con dos orientaciones en 13 de los bloques. Fabric y Pumpkin enviaron los mismos 101 IDs y propiedades al cliente, y el servidor conservó los IDs de los bloques al reabrir el mundo. Pumpkin reutilizó SimpleJoinMessages sin JVM. Quedan la distribución del paquete de recursos y el tratamiento de los estados vanilla reservados por ese paquete.

#### Enredaderas, hojas y bloques vanilla compartidos con Filament

El host porta de `DefaultModelData` de Polymer 0.18.7 las listas de estados de los tipos `vines` y `leaves`. Las enredaderas usan los estados de `twisting_vines`, `weeping_vines` y `cave_vines` salvo los predeterminados. Las hojas usan los estados sin agua de las hojas de azalea, azalea florida, abedul, abeto, roble pálido y los tres álamos, salvo el predeterminado persistente. Cuando Polymer cede un estado vanilla a un bloque de Filament, los bloques vanilla reales en ese estado se muestran al cliente con el estado predeterminado de su bloque. Las hojas lo muestran persistente y todos conservan `waterlogged`, como en `BlockResourceCreator::requestBlockImpl` y `SPECIAL_REMAPS`. El motor recibe esa segunda tabla junto a la proyección y la aplica en los mismos paquetes. [Parche del host aislado](experiments/fabric-filament-shared-states.patch)

El JAR de ensayo contiene los 50 bloques originales no virtuales de Aria Backrooms de tipo `full_block`, `vines` y `leaves`. [Artefacto fijado](../../worldgen-artifacts.lock) Fabric 26.3 con Filament 1.8.12 y Polymer 0.18.7 y Pumpkin coincidieron en los nueve bloques comprobados, en el arranque inicial y al reabrir el mismo mundo. El cliente recibió `twisting_vines[age=3]` y `[age=2]` para `computer` al norte y al este, y `azalea_leaves[distance=1,persistent=true]` y `[persistent=false]` para `level_0.1_counter` al norte y al oeste. Un `note_block[instrument=basedrum,note=3]`, un `note_block[note=24]` y un `twisting_vines[age=1]` vanilla colocados en el mundo llegaron como `note_block` y `twisting_vines` predeterminados, porque sus estados estaban cedidos. Las dos referencias fijaron `random_tick_speed` en 0 antes de colocar los bloques, para que las enredaderas vanilla no crecieran entre los dos arranques. Pumpkin ejecutó SimpleJoinMessages desde caché con `PATH` vacío y sin JVM.

Los 33 bloques virtuales de Aria Backrooms, como `agoraphobia_enter`, no consumen estados desde el principio de la lista. Polymer les da un estado vacío compartido por tipo, tomado desde el final de la lista y, para las enredaderas, el último estado de `twisting_vines`. La referencia mostró `twisting_vines[age=25]`. Filament los dibuja además con entidades de visualización, que el host todavía no reproduce. Por eso el host rechaza por ahora los bloques con `virtual: true`.

#### Ítems de bloque de Filament en el cliente

El host registra el ítem de cada bloque de Filament como ítem dinámico vinculado al bloque, con su tamaño de pila. El motor recibe cómo debe verlo el cliente y lo aplica al serializar cada pila. El cliente recibe `minecraft:paper` con los componentes que añade `PolymerItemUtils::createItemStack`: `item_model` con el ID del ítem, `use_cooldown` con ese ID como grupo, `enchantment_glint_override` desactivado, `item_name` traducible, `custom_data` con la pila original bajo `$polymer:stack` y `tooltip_display` con los encantamientos y modificadores de atributo ocultos. La comparación de las pilas con huella que envía el cliente al hacer clic usa la misma pila proyectada. Una pila proyectada que el cliente devuelve, como en modo creativo, se restaura al ítem registrado con la cantidad recibida. [Parche del host aislado](experiments/fabric-filament-items.patch)

Con el mismo JAR de 47 bloques originales se dieron `void_stone`, `level_0_light` y `level_5_window` en cantidades de 3, 1 y 64. Fabric 26.3 con Filament 1.8.12 y Polymer 0.18.7 y Pumpkin coincidieron en el ítem, la cantidad, el nombre y el parche de componentes de cada pila que listó el cliente, en el arranque inicial y al reabrir el mismo mundo. El recuento por ID en el servidor encontró las tres pilas antes y después de reiniciar. En los dos servidores el cliente de ensayo no listó la primera ranura de la barra rápida en algunas ejecuciones, aunque el servidor contaba sus tres unidades. Pumpkin ejecutó SimpleJoinMessages desde caché con `PATH` vacío y sin JVM.

Un cliente 26.3 devolvió una pila proyectada de `backrooms:level_0_light` al inventario creativo. Fabric y Pumpkin conservaron el ID original en la nueva ranura y al volver a cargar el mundo. Pumpkin restaura la pila en el manejador de inventario creativo después de verificar el modo de juego, también para el formato con longitud que usa 26.3.

Quedan la colocación desde el cliente, el texto adicional de `lore` y la presentación de componentes propios del ítem, como un tamaño de pila distinto de 64.

### Avances al pisar un bloque

El disparador `minecraft:location` admite `minecraft:entity_properties` con un predicado `minecraft:stepping_on` sobre el bloque. El selector admite un ID, una lista de IDs o una etiqueta de bloques. El host verifica los IDs al cargar el avance. Durante el disparo consulta el bloque de apoyo del jugador cuando está en el suelo y el chunk está cargado. Una lista vacía nunca concede el avance. [Parche del host aislado](experiments/fabric-stepping-on-advancements.patch)

En el JAR de ensayo, ambos servidores rechazaron al jugador suspendido sobre el bloque y concedieron los avances por ID y por etiqueta aportada por el JAR al pisar el bloque de diamante. El criterio de lista se concedió al pisar una losa inferior colocada sobre piedra. Se comprobaron los avances y una sola ejecución de la recompensa tras reiniciar. Pumpkin ejecutó SimpleJoinMessages en ambos arranques sin JVM.

Con el JAR íntegro en la referencia Fabric, pisar hormigón negro dejó pendiente `backrooms:objects/void_stone` y pisar el bloque original concedió el avance. El análisis del JAR en Pumpkin ya supera ese criterio y se detiene en el filtro de bloque en la posición del jugador de `phenomena/unnumbered/black_sludge.json`. El avance original de `void_stone` requiere además registrar el bloque de Filament en Pumpkin. [Versiones y hashes](../../worldgen-artifacts.lock)

### Avances de ubicación por bloque y luz

Un criterio `minecraft:location` con `location_check` puede filtrar el bloque que ocupa el jugador por ID, lista o etiqueta. La luz admite un nivel exacto o un rango de luminosidad combinada. El host verifica estos filtros en un chunk cargado y usa el cálculo de Pumpkin del máximo entre la luz de bloque y la luz del cielo tras aplicar el oscurecimiento. El bloque de apoyo se comprueba por separado con `stepping_on`. [Parche del host aislado](experiments/fabric-block-light-advancements.patch)

En un JAR de ensayo, Fabric 26.3 y Pumpkin dejaron pendiente el avance cuando el agua estaba en otro bioma o por debajo de la posición del jugador. Lo concedieron por ID, lista y etiqueta cuando el jugador ocupó el agua en el bioma permitido. También distinguieron la luz de la antorcha, la oscuridad tras retirarla y las diferencias entre mediodía y medianoche en el Overworld. Los siete avances y una sola ejecución de la recompensa persistieron al reiniciar. Pumpkin ejecutó SimpleJoinMessages sin JVM en ambos arranques.

El análisis del JAR íntegro de Aria Backrooms admite ahora los criterios de `black_sludge.json` y `paranoia_hotspot.json`. Se detiene en `data/backrooms/advancement/reset_repair_cost.json`, cuyo criterio de inventario solo especifica el filtro de bioma. [Versiones y hashes](../../worldgen-artifacts.lock)

### Avances al cambiar el inventario sin filtro de objetos

El lector acepta `minecraft:inventory_changed` sin `conditions`, sin `items` o con una lista vacía. El evento de inventario existente en Pumpkin sigue controlando el momento de la concesión y aplica los demás filtros, como la ubicación del jugador.

Un JAR de ensayo conservó el avance original `backrooms:reset_repair_cost` y usó una función de marcador para observar su ejecución. Fabric 26.3 y Pumpkin completaron los criterios sin filtro al recibir papel. El avance original siguió pendiente al cambiar el inventario fuera del bioma permitido y al entrar en el bioma. Recibir un palo dentro del bioma lo concedió una vez. Un avance de ensayo con el mismo filtro revocó su propia concesión y volvió a dispararse al vaciar el inventario. Tras reiniciar se conservaron el avance original y los contadores de ambas funciones. Pumpkin ejecutó SimpleJoinMessages sin JVM en los dos arranques.

El análisis del JAR íntegro supera `reset_repair_cost.json` y alcanza `data/backrooms/advancement/use_check/bed.json`, cuyo disparador es `minecraft:slept_in_bed`. La prueba posterior del host nativo ejecuta la [función original que modifica el coste de reparación](#modificadores-de-ítem-declarados-en-un-jar). [Versiones y hashes](../../worldgen-artifacts.lock)

En la referencia Fabric con el JAR íntegro, un pico conservó el coste de reparación de 9 en el Overworld. En `backrooms:level_0`, dos picos con costes iniciales de 9 y 13 quedaron con coste 0. La función original aplica el modificador de ítems y revoca el avance al terminar para que pueda dispararse de nuevo.

#### Modificadores de ítem declarados en un JAR

El lector descubre `data/<namespace>/item_modifier/<ruta>.json` y el host compila los modificadores `set_components` para coste de reparación, daño y modelo de ítem. Admite condiciones de bioma y dimensión y de ítems equipados. El comando `/item modify` evalúa la condición con la posición y la entidad de origen del comando, y aplica el cambio a la ranura indicada. Los modificadores aportados por JAR se compilan antes de arrancar el mundo. [Parche del host aislado](experiments/fabric-item-modifiers.patch)

El JAR de ensayo conservó byte por byte el avance, la función y el modificador `backrooms:reset_repair_cost`. Una etiqueta de ensayo delimitó el bioma permitido. En Fabric 26.3 y Pumpkin, un pico conservó su coste inicial de 9 fuera del bioma y volvió a 0 dentro con costes iniciales de 9 y 13. La función original revocó el avance, y el cliente recibió el coste y conservó el dato personalizado del pico, también tras reiniciar. Otro modificador cambió el modelo del pico al comprobar la mano principal de la entidad que ejecutaba el comando. La variante para bloques pasó de coste 9 a 2 en un pico guardado en un cofre en ambos servidores. En Pumpkin, SimpleJoinMessages funcionó con un módulo nativo sin JVM en ambos arranques. [JAR y hash](../../worldgen-artifacts.lock)

### Predicados por identificador desde JARs Fabric

El lector descubre `data/<namespace>/predicate/<ruta>.json`. Los predicados de JAR se validan y compilan al arrancar. El host usa el evaluador nativo de Pumpkin para `execute if predicate` y `execute unless predicate`. Las referencias pueden cruzar entre JAR y siguen la sintaxis de Minecraft 26.3. Una referencia desconocida o circular hace fallar la carga del host con el nombre y el JAR. [Parche del host aislado](experiments/fabric-named-predicates.patch)

En un JAR de ensayo, Fabric 26.3 y Pumpkin evaluaron los archivos originales `below_y_100`, `outside_260` y `advancement/photoshop`. La posición de la entidad se comprobó por separado del origen del comando. Un segundo JAR referenció el primero y distinguió el progreso parcial del avance completo. El resultado se conservó al reabrir el mismo mundo y Pumpkin ejecutó SimpleJoinMessages sin JVM.

El inventario admite los 78 archivos originales de predicados de Aria Backrooms en un JAR de ensayo, incluidos los dos que consultan a qué entidad mira el jugador. Este recuento mide la lectura de los archivos. [JAR y hash](../../worldgen-artifacts.lock)

#### Predicados sobre la entidad que mira el jugador

`type_specific/player.looking_at` evalúa la entidad más cercana que intersecta la mirada hasta 100 bloques. Sigue el orden de Minecraft 26.3. Excluye espectadores, comprueba el predicado sobre esa entidad y verifica la línea de visión del jugador. El filtro se puede combinar con requisitos de avances. [Parche del host aislado](experiments/fabric-predicate-looking-at.patch)

Un cliente apuntó a un soporte para armaduras y a una vaca con predicados que conservaron la estructura de los archivos originales. Fabric y Pumpkin coincidieron al mirar en dirección contraria, interponer piedra y colocar la vaca delante. Aceptaron el soporte a 80 bloques y lo rechazaron a 101. El resultado dentro del alcance se conservó después de reiniciar con SimpleJoinMessages, con la caché nativa reutilizada y sin JVM en Pumpkin. La prueba de juego con las entidades de Filament `backrooms:hound` y `backrooms:smiler` queda pendiente de registrarlas.

### Filament, predicados y modificadores en la misma instancia

Cuatro JAR de ensayo combinaron las definiciones originales de 47 bloques completos, un predicado de coordenadas de Aria Backrooms, una referencia a ese predicado desde otro JAR y el avance, la función y el modificador originales del coste de reparación. Fabric 26.3 y Pumpkin coincidieron en los seis estados de bloque que leyó el cliente. Ambos comprobaron la condición falsa fuera de la cota y resolvieron la referencia en la dimensión de ensayo. El pico pasó de coste 9 a 0 dentro de la dimensión y conservó su dato personalizado. El pico y los bloques se recuperaron al reabrir el mundo.

Pumpkin ejecutó SimpleJoinMessages con un módulo nativo compilado en el primer arranque y reutilizado con `PATH` vacío en el segundo. El ensayo comprobó que el proceso no cargó `libjvm` ni `libjli`. La serie de 89 parches se aplicó en un checkout limpio de Pumpkin `f38758a86`.

### Avances al dormir y consumir un objeto

El lector conecta `minecraft:slept_in_bed` con la entrada aceptada en una cama. El disparador `minecraft:consume_item` admite un criterio sin filtro o un predicado por ID, lista o etiqueta, cantidad y `custom_data`. El host reutiliza los filtros del inventario y consulta la pila antes de descontar la unidad consumida. [Parche del host aislado](experiments/fabric-sleep-consume-advancements.patch)

El JAR de ensayo conservó la definición original del avance de cama de Aria Backrooms y sustituyó la función de recompensa por un contador. Un cliente comprobó que la interacción al mediodía dejaba el avance pendiente y dormir a medianoche lo concedía. En la prueba de consumo se usaron manzanas doradas para ensayar tres casos. Una pila con datos incorrectos concedió los avances de consumo sin filtro y por ID. El criterio que además exigía una etiqueta de ítems, la marca `found_level` y al menos dos unidades en la pila solo se concedió con los tres requisitos. [Versiones y hashes](../../worldgen-artifacts.lock)

Fabric 26.3 y Pumpkin coincidieron en el arranque inicial y tras reabrir el mismo mundo. Los avances y una ejecución de cada recompensa persistieron. El proceso de Pumpkin ejecutó SimpleJoinMessages con caché nativa en ambos arranques y sin bibliotecas JVM cargadas.

El inventario del JAR íntegro de Aria Backrooms ya supera todos sus archivos de avances y llega a `data/backrooms/damage_type/sanity.json`. Vincular los consumibles de Filament y las funciones originales sigue pendiente.

### Tipos de daño desde JARs Fabric

El lector acepta `damage_type/` con los campos del códec de Minecraft 26.3 y rechaza campos desconocidos y la sustitución de tipos `minecraft:`. También lee `tags/damage_type/`, incluidas las ampliaciones de etiquetas vanilla. El host reúne los tipos de todos los JAR, rechaza duplicados y resuelve las etiquetas contra el registro, con los miembros obligatorios comprobados. El datapack integrado de Pumpkin recibe las definiciones antes que los datapacks del disco. Tras asignar los IDs numéricos, el motor publica las etiquetas ampliadas. `has_tag` y la sincronización de etiquetas con el cliente las consultan. [Parche del host aislado](experiments/fabric-damage-types.patch)

El JAR de ensayo contiene los tres recursos originales de Aria Backrooms 1.1.0, copiados byte a byte: `backrooms:sanity`, `backrooms:window` y su ampliación de `minecraft:no_knockback`. [Artefacto fijado](../../worldgen-artifacts.lock) Un cliente Fabric 26.3 con un mod de sondeo recibió cada evento de daño y resolvió el tipo desde su ID numérico. Obtuvo `backrooms:sanity` y `backrooms:window` con sus `message_id` originales. El control `minecraft:mob_attack` desde un punto situado un bloque al norte empujó al jugador. Los dos tipos del mod no lo desplazaron. `minecraft:generic` no sirve de control porque la etiqueta vanilla `no_knockback` ya lo incluye.

Fabric 26.3 y Pumpkin coincidieron en los tres casos en el arranque inicial y al reabrir el mismo mundo. Pumpkin ejecutó SimpleJoinMessages con la caché nativa compilada y después reutilizada, con `PATH` vacío y sin `libjvm` ni `libjli`. La distancia del empuje de control fue de 1,989 bloques en Fabric y de 2,064 en Pumpkin. Esa diferencia ya existía en el empuje de Pumpkin y no forma parte de este cambio.

El inventario del JAR íntegro de Aria Backrooms ya supera sus tipos de daño y llega a `data/backrooms/dialog/wiki.json`.

### Diálogos desde JARs Fabric

El lector acepta `dialog/` con los tipos `notice`, `confirmation`, `multi_action`, `server_links` y `dialog_list` del códec de Minecraft 26.3. Valida los textos, los botones, los cuerpos `plain_message` y las acciones de URL, comando, portapapeles, página y `show_dialog`, y rechaza campos desconocidos. Quedan fuera del contrato los campos de entrada, los cuerpos de ítem y las acciones personalizadas o dinámicas. El host comprueba que cada referencia a otro diálogo o etiqueta exista en los JAR o en vanilla y añade las definiciones al registro dinámico `minecraft:dialog`. `/dialog show` admite ahora un ID del registro y lo envía al cliente como ID numérico. Un ID desconocido devuelve el mismo error que vanilla. [Parche del host aislado](experiments/fabric-dialogs.patch)

El JAR de ensayo contiene los 179 diálogos originales de Aria Backrooms 1.1.0, copiados byte a byte. [Artefacto fijado](../../worldgen-artifacts.lock) Un cliente Fabric 26.3 con un mod de sondeo abrió `backrooms:wiki` por su ID, con siete botones. Pulsó el apartado de objetos y el cliente resolvió por sí mismo `backrooms:wiki/objects` desde el registro recibido, con 17 botones. Después abrió la lista de `almond_water` y `/dialog clear` cerró la pantalla.

Fabric 26.3 y Pumpkin coincidieron en las pantallas, los títulos, el número de botones y el error del ID inexistente, en el arranque inicial y al reabrir el mismo mundo. Pumpkin ejecutó SimpleJoinMessages con la caché nativa compilada y después reutilizada, con `PATH` vacío y sin `libjvm` ni `libjli`.

El inventario del JAR íntegro de Aria Backrooms ya supera sus diálogos y llega a `data/backrooms/filament/block/agoraphobia_enter.json`.

## Avances que desbloquean recetas desde JARs Fabric

El lector admite `rewards.recipes`, el disparador `minecraft:inventory_changed` con filtros por IDs de ítem, etiqueta y cantidad, y `minecraft:recipe_unlocked` con uno o varios IDs. El host usa los listeners de Pumpkin y concede las recompensas a través del recetario persistente. Una receta recién aprendida dispara el avance correspondiente después de liberar el bloqueo del recetario. Repetir el desbloqueo de una receta ya conocida no ejecuta ese disparador. [Parche del host aislado](experiments/java-advancement-recipe-rewards.patch)

El JAR original de Craftable Coral Blocks 1.0 para Minecraft 26.3 cargó diez avances y diez recetas. En Fabric 26.3 y Pumpkin, dar tierra al jugador dejó ambos avances de prueba incompletos. Al recibir un abanico de coral cerebro, el jugador completó `has_brain_coral_fan` y aprendió la receta del bloque de coral cerebro. Al conceder la receta del bloque de coral cerebro muerto, el avance completó `has_the_recipe`. Las dos recetas y las fechas de ambos criterios se conservaron al reiniciar. Pumpkin ejecutó SimpleJoinMessages desde caché con `PATH` vacío y sin JVM. [Artefacto fijado](../../worldgen-artifacts.lock)

Se repitieron ambos desbloqueos y el reinicio en una instancia Pumpkin con los JAR originales de Craftable Coral Blocks, The Dreaming Realm y SimpleJoinMessages. Las dos dimensiones de Dreaming estuvieron disponibles y el cliente recibió el saludo del plugin en ambas conexiones. El proceso nativo conservó los dos avances al reabrir sin JVM.

### Recetas de horno desde JARs Fabric

El host valida `smelting`, `blasting` y `smoking` por su tipo de receta, con ingredientes por ítem o etiqueta y resultados con cantidad y componentes persistentes. El catálogo de Pumpkin sirve al tick, a Mayús + clic y al recetario. Al encender el combustible, los hornos ajustan la duración con su multiplicador y guardan el progreso y los usos por ID de receta. El parche se aplica sobre el checkout aislado. [Parche](experiments/fabric-furnace-recipes.patch)

Better Craftables 8.0.0 se cargó desde su JAR publicado con Fabric Resource Loader v1. Pumpkin leyó 21 etiquetas de ítems, 358 recetas y 139 avances. Tanto Fabric 26.3 como Pumpkin conservaron 41 ticks de progreso al guardar con el horno y el alto horno activos. Un brote de roble produjo un arbusto seco con una duración de 80 ticks. Un bloque de oro en bruto produjo un bloque de oro a los 800 ticks con carbón en el alto horno. Ambos guardados conservaron los IDs y un uso de cada receta. Pumpkin reabrió con SimpleJoinMessages en caché, `PATH` vacío y sin `libjvm` ni `libjli`. [Comparador](../../benchmarks/furnace_recipes.py) · [JAR publicado](https://modrinth.com/datapack/better-craftables/version/2UkGDTXL)

Tras reiniciar, un cliente Fabric 26.3 recogió el arbusto seco con Mayús + clic y recibió un punto de experiencia. Seleccionó después la receta de cuero en el recetario del horno. El cliente recibió una duración de 200 ticks y 1 punto de experiencia para la receta y colocó la carne podrida en el hueco de entrada en los dos servidores. El cliente conectado a Pumpkin también recibió el saludo de SimpleJoinMessages.

### Recetas de hoguera y ahumador desde JARs Fabric

La hoguera usa el catálogo de recetas de Pumpkin al colocar cada ingrediente y al resolver el resultado de la cocción. Conserva la duración y el progreso por hueco en el guardado. Los ticks intermedios avanzan el contador sin volver a consultar el catálogo. La validación acepta tiempos de hoguera de 32 bits y el resultado conserva sus componentes y cantidad. [Parche del host aislado](experiments/fabric-campfire-recipes.patch)

Los JAR íntegros de Rotten to Leather 4.0.1 y SmeltingOverload 1.0 cargaron juntos 225 recetas en Pumpkin. Un cliente 26.3 colocó un palo, carne podrida y oro en bruto en tres huecos de la misma hoguera. Fabric 26.3 y Pumpkin guardaron 41 ticks por hueco, reabrieron el mundo y soltaron una antorcha a los 80 ticks, un cuero a los 300 y un lingote de oro a los 600. Un ahumador conservó el mismo progreso y produjo cuero con carbón en 75 ticks. El cliente recibió el saludo de SimpleJoinMessages y el host reabrió con el módulo en caché y sin JVM. [Comparador](../../benchmarks/campfire_recipes.py) · [Artefactos fijados](../../worldgen-artifacts.lock)

### Avances con estilo, botín y recetas solapadas

El lector de avances admite los componentes de texto de Minecraft para el título y la descripción. El host usa los mismos componentes al enviar los avances y sus mensajes, con traducciones, color y fuente. Los avances que solo requieren un tick usan el listener de Pumpkin. Las tablas de botín sin `type` usan el contexto de la operación que solicita el botín. [Parche de avances](experiments/fabric-styled-advancements.patch)

Martini’s Cooking and Smelting para 26.3 y 26.4 cargó el JAR original con 109 recetas, cinco avances y tres tablas de botín. En Fabric 26.3 y Pumpkin, un cliente completó el avance inicial al entrar y el de cobre al desbloquear su receta. El cliente recibió el mismo texto verde y la misma fuente en títulos y descripciones. Conservó los dos avances y los 50 puntos de experiencia tras reiniciar. Al evaluar el botín del cofre de Ender con un pico de hierro, recibió ocho bloques de obsidiana y un cofre. Pumpkin ejecutó también SimpleJoinMessages en ambos arranques y reabrió con el módulo en caché, `PATH` vacío y sin JVM. [Comparador](../../benchmarks/advancement_cooking.py) · [JAR publicado](https://modrinth.com/datapack/martinis-cooking-and-smelting/version/Qzn5HSHL)

El catálogo combina las recetas incorporadas y las de los JAR al cargar. Para recetas de cocción que comparten ingrediente, compara la ruta del identificador y después su namespace, igual que el registro de Minecraft Java 26.3. Un reemplazo por ID ocupa la entrada original. Martini’s añadió alternativas para la carne de res. Ambos servidores eligieron su receta de 50 ticks en la hoguera y la receta de Minecraft de 100 ticks con carbón en el ahumador. El guardado del ahumador registró el ID vanilla una sola vez. [Parche del catálogo](experiments/java-cooking-recipe-order.patch)

### Cortapiedras desde JARs Fabric

El host incorpora las recetas `minecraft:stonecutting` que declara el JAR y valida ingredientes, cantidades y componentes del resultado. El menú y su paquete Java 26.3 usan el mismo catálogo. Ordenan por ruta y namespace, aplican los reemplazos por ID y filtran por el ítem de entrada. El botón del cliente selecciona así la receta que muestra el menú. [Parche del host aislado](experiments/fabric-stonecutting-recipes.patch)

Stonecuttable Smooth Stone 1.12 y Crafting Refinements Stonecutter Solutions 5.0 cargaron juntos 240 recetas y 236 avances desde sus JAR publicados. El cliente vio las mismas cinco opciones para adoquín, siete para tronco de roble sin corteza y una para piedra lisa en Fabric 26.3 y Pumpkin. Seleccionó y retiró una piedra lisa, cuatro tablones de roble y dos losas de piedra lisa. Los tablones y las losas siguieron en el inventario al volver a entrar. Pumpkin mostró el saludo de SimpleJoinMessages antes y después de reiniciar y reutilizó el módulo en caché con `PATH` vacío y sin JVM. [Comparador](../../benchmarks/stonecutter_recipes.py) · [Artefactos fijados](../../worldgen-artifacts.lock)

## Macros de funciones con NBT

El lector acepta líneas de macro con parámetros `$(nombre)` y valida la sintaxis al descubrir el JAR. El host admite un compuesto directo o un compuesto leído de una entidad, un bloque o el almacenamiento de comandos. Una macro puede sustituir cadenas, números NBT finitos y matrices tipadas de bytes, enteros y long. El host verifica los argumentos y analiza los comandos expandidos antes de ejecutar el cuerpo de la función. Las listas y los compuestos como valores de sustitución quedan pendientes. [Parche del host aislado](experiments/fabric-function-macros.patch)

El NBT de una entidad marcador aportó el compuesto `data.nullscape.exit` para el archivo original `position_other_side.mcfunction` de Nullscape 2.0.1. La prueba conservó el archivo intacto y sustituyó la función de destino por una que coloca un marcador para leer su posición. Fabric 26.3 y Pumpkin Hybrid coincidieron en `(2.25, 96.75, 3.5)` al combinar coordenadas NBT de tipos `double`, `float` y `long`. Ambos conservaron el marcador de puntuación inicial al omitir un parámetro y obtuvieron 42 y −31 con argumentos de almacenamiento y directos. En Pumpkin, un argumento que expandía un comando inválido también conservó la puntuación inicial. Con un cliente conectado, otra macro leyó `x=4` del NBT de un cofre. Pumpkin ejecutó la macro tras `/reload`, funcionó con `PATH` vacío y reutilizó el módulo de FreshGreeting sin cargar JVM.

## Retorno de funciones de datapack

Cada cuerpo tiene su propio estado de retorno. `return <entero>` finaliza ese cuerpo y proporciona un resultado exitoso, incluso si vale cero. `return fail` finaliza el cuerpo y comunica un fallo con resultado cero. Llegar al fin del cuerpo deja sin modificar el marcador de `execute store` del llamador. Al llamar a una etiqueta con varios cuerpos, se ejecutan en orden y se suman los retornos. [Parche del host aislado](experiments/fabric-function-returns.patch)

La prueba diferencial en Fabric Loader 0.20.1 con Fabric API 0.166.2+26.3 y en el host nativo de Pumpkin 26.3 ejercitó funciones anidadas, condiciones, valores negativos y etiquetas. La función anidada devolvió −7, el llamador continuó y devolvió 29, y la etiqueta que ejecutó la función anidada y otra que devolvió 5 dio −2. Una función sin retorno conservó ambas puntuaciones de control en 113. El host nativo reutilizó el ELF de FreshGreeting con `PATH` vacío y sin `libjvm` en los mapas del proceso. La prueba Java usó Temurin 25.0.5.

También se ejecutó `nullscape:link_rift/place_other_side` desde el JAR publicado de Nullscape 2.0.1 (SHA-256 `ecdcb447d8c9d0e2febb56c259949414a809054b9b37d9171b537faf1f079600`). En un chunk cargado del End, se colocó lapislázuli en el origen `(4041, 242, -583)` y encima, y roca madre un bloque al este. Con `#loaded nullscape.temp` en 1, ambos servidores guardaron cero en el marcador de éxito y conservaron la roca madre. El host anterior guardaba uno y borraba ese bloque al ejecutar el `fill` posterior. [Continuación de funciones al cargar terreno](#forceload-y-escritura-en-la-misma-función)

### Retorno del resultado de otro comando

`return run` propaga el éxito y el valor del comando. Si una condición posterior descarta todas las fuentes o el comando llamado termina sin devolver un valor, la función devuelve un fallo. Si una condición anterior impide alcanzar `return run`, la función sigue ejecutando sus líneas. Con varios ejecutores se usa el primero que llega a la ejecución del comando, y una etiqueta de funciones visita sus miembros hasta el primer retorno explícito, incluido `return fail`. [Parche del host aislado](experiments/fabric-function-return-run.patch)

Fabric 26.3 y Pumpkin Hybrid coincidieron en 19 casos, con `execute store result` y `execute store success` en cada uno. Se compararon puntuaciones, trazas de comandos y el ejecutor elegido por el selector. La prueba cargó Nullscape 2.0.1 en ambos servidores y FreshGreeting desde la caché nativa en Pumpkin. El fixture tiene SHA-256 `0a4ac6713094565fa52ae970f377b09539fbb094b0e11f8e953709b1667a4974`.

El [comparador](../../benchmarks/function_returns.py) crea dos mundos de prueba. Usa una plantilla Fabric 26.3 con el servidor, sus bibliotecas, la EULA aceptada, Fabric API 0.166.2+26.3 y el JAR original de Nullscape. La plantilla Pumpkin aporta `pumpkin.toml`, `plugins/` y la caché AOT. El script verifica los JAR de la referencia y comprueba que el servidor nativo carga un módulo desde la caché sin JVM.

```sh
python3 -B benchmarks/function_returns.py \
  --java /ruta/java25/bin/java --fabric-template /ruta/fabric-263 \
  --launcher target/debug/pumpkin-hybrid-compat --host "$content_host" \
  --native-template /ruta/instancia-pumpkin --work .local/return-run
```

## Plantillas de estructuras en JARs Fabric

El lanzador descubre plantillas `data/<namespace>/structure/<ruta>.nbt` en JARs Fabric de datos y sus overlays activos. Comprueba el NBT comprimido y señala la ruta del recurso si falla. Si dos JAR declaran el mismo ID, el diagnóstico identifica ambos. El host valida el formato de la plantilla y la registra en la caché de Pumpkin al arrancar y al ejecutar `/reload`. Un datapack habilitado del mundo puede sustituir ese ID.

La prueba copió los bytes de `crashed_ship/loot/brewing_stand_0.nbt` de Nullscape 2.0.1 a un JAR mínimo con descriptor Fabric y a un datapack de referencia de Fabric 26.3. Con `/place template nullscape:crashed_ship/loot/brewing_stand_0`, ambos servidores colocaron un soporte para pociones vacío y un bloque jigsaw con orientación `up_south` y el mismo objetivo NBT. El datapack de sustitución aportó `brewing_stand_1.nbt` bajo el primer ID. Ambos servidores colocaron la poción de curación fuerte con el datapack activo, incluida la recarga, y recuperaron el soporte vacío al deshabilitarlo. Fabric imprimió `minecraft:strong_healing` y Pumpkin imprimió su ID de registro `25`. En el host se repitió la prueba con un cliente Fabric 26.3, FreshGreeting desde la caché AOT y sin JVM en el servidor.

El inventario del JAR completo supera las 27 plantillas. Quedan el portal completo y la generación natural de las estructuras, sus pools y el procesamiento de sus piezas.

## Carvers de cañones en JARs Fabric

Hybrid carga archivos `worldgen/carver` de tipo `minecraft:canyon` con namespace propio. Los biomas admitidos seleccionan por ID los cañones de cualquier JAR instalado y los carvers integrados de Minecraft. El orden de la lista se conserva para la semilla de generación. Se admiten alturas constantes, uniformes, trapezoidales y sesgadas hacia abajo. Cambiar un carver referenciado cambia la huella del bioma que se comprueba antes de reabrir el mundo.

El ensayo copió los nueve JSON originales de Nullscape 2.0.1 a un JAR de datos y asignó `nullscape:canyon` en un bioma de prueba de otro JAR. Una segunda dimensión usó la misma semilla `881`, el mismo terreno y una lista de carvers vacía. Fabric 26.3 recibió los mismos recursos como datapack. En los chunks `(0,3)`, `(0,4)`, `(1,4)` y `(-3,-4)` el cañón sustituyó 4.840 bloques de piedra del End por aire respecto al control. Los ocho chunks de 128 bloques de altura coincidieron bloque por bloque. Pumpkin guardó los resultados en Anvil, con un cliente Fabric conectado, FreshGreeting desde caché y sin JVM en el servidor. En una copia del mundo, cambiar la probabilidad de `0.02` a `0.05` provocó el rechazo del arranque y dejó intactos los 40 archivos guardados.

Los biomas del JAR publicado de Nullscape declaran listas de carvers vacías.

### Reemplazo de excavadores vanilla

El cargador reconoce los identificadores vanilla de los excavadores además de los recursos con namespace propio. El host resuelve las referencias de los biomas y prepara sus listas en el arranque, conservando el orden y los identificadores. Los biomas declarados por un JAR conservan su lista explícita. [Parche del host aislado](experiments/fabric-vanilla-carvers.patch)

Se aisló `data/minecraft/worldgen/carver/nether_cave.json` sin modificar su contenido del JAR publicado de Amplified Nether 1.3.0 para Minecraft 26.3. El recurso reemplaza el excavador del Nether por un cañón con probabilidad cero. En mundos con semilla 20261119, los dos motores generaron más netherrack y menos aire en las tres muestras del Nether. La muestra del Overworld conservó sus recuentos en cada motor. Se contabilizaron las capas Y=16 a Y=111 en los chunks del Nether guardados en Anvil. Pumpkin arrancó y reabrió el mundo con FreshGreeting desde la caché, con `PATH` vacío y sin JVM. [JAR y hash fijados](../../worldgen-artifacts.lock)

El JAR de prueba contiene el recurso original y los descriptores mínimos `fabric.mod.json` y `pack.mcmeta` para el formato de datos 121.0. Su SHA-256 es `f7ccfcfbec2dbee16654cba6a42b5f0c6e30b5246ebeede4fb6b045ea7fcba2e`.

| Chunk del Nether | Netherrack en Fabric, control → reemplazo | Netherrack en Pumpkin, control → reemplazo |
| --- | ---: | ---: |
| (1, 1) | 11.421 → 11.536 | 11.423 → 11.538 |
| (25, −14) | 19.562 → 19.675 | 19.564 → 19.675 |
| (−30, 32) | 20.256 → 20.286 | 20.258 → 20.285 |

Los tres recuentos de netherrack de Pumpkin se conservaron al reabrir ese guardado. En otra generación desde cero, los recuentos de Pumpkin variaron hasta tres bloques por muestra y se mantuvo el aumento con el reemplazo.

El JAR completo arrancó en Fabric Loader 0.20.1. La validación de Pumpkin supera `basalt_pillar_base.json` y `glowstone.json`. El siguiente recurso pendiente es `spring_closed.json`. [Definiciones de features](#definiciones-de-features-en-el-registro-minecraft) · [Piedra luminosa](#expansión-por-vecinos-en-jars-fabric)

## Definiciones de features en el registro Minecraft

El perfil distingue la definición bajo `worldgen/feature` y sus colocaciones bajo `worldgen/placed_feature`. Un JAR puede reemplazar una definición vanilla y conservar las colocaciones originales que la usan. También puede aportar un ID nuevo bajo `minecraft:` que una colocación del JAR resuelve por su nombre. El host prepara el registro antes de abrir el mundo. Para evitar ciclos al volver a enlazar colocaciones vanilla, los reemplazos del registro se compilan con colocaciones inline y definiciones explícitas de sus referencias. [Parche del host aislado](experiments/fabric-configured-feature-overrides.patch)

Con semilla 20261119, se compararon tres chunks guardados del Nether, entre Y=16 y Y=111. El primer JAR de prueba sustituyó `minecraft:ore_quartz` por `no_op`, conservando las colocaciones vanilla. El segundo mantuvo ese reemplazo, incorporó los bytes de la definición `ore_quartz_nether.json` de Amplified Nether 1.3.0 y redirigió la colocación del mismo nombre al ID nuevo. Se usaron los modificadores de colocación del mod original, incluidos sus 32 intentos de generación. [JAR publicado y hash](../../worldgen-artifacts.lock)

| Chunk del Nether | Cuarzo en Fabric, control → reemplazo → ID nuevo | Cuarzo en Pumpkin, control → reemplazo → ID nuevo |
| --- | ---: | ---: |
| (1, 1) | 125 → 0 → 218 | 125 → 0 → 218 |
| (25, −14) | 157 → 0 → 311 | 163 → 0 → 317 |
| (−30, 32) | 176 → 0 → 396 | 176 → 0 → 396 |

Ambos motores conservaron los recuentos al reiniciar. La muestra de piedra del Overworld se mantuvo en cada motor. Pumpkin cargó FreshGreeting desde la caché con `PATH` vacío y sin JVM. Los JAR de prueba del reemplazo y del ID nuevo tienen SHA-256 `bd9cdf63857cea129471b21f27580130b9dff7cc69cdaad1384cb2ded06eb9bb` y `13d63e9e4fc33c9bac1e27d1013bb5c384f69122d68f289265bf1dd82e858159`, respectivamente.

## Expansión por vecinos en JARs Fabric

El cargador admite `minecraft:random_neighbor_spread` y lo ejecuta con el generador Rust de Pumpkin. Los JAR pueden elegir el estado, los vecinos por bloque o etiqueta y la condición de reemplazo. El validador comprueba el intervalo de Minecraft 26.3 de 1 a 3.000 intentos y los desplazamientos. Los proveedores trapezoidales aceptan `min` y `max` tanto en la expansión como en `minecraft:offset`.

Un JAR de prueba activó `glowstone.json` de Amplified Nether 1.3.0 sin modificar esa definición. Las dos colocaciones del mod se redirigieron al ID de esa definición. El control usó las mismas colocaciones y un intento por origen. La prueba contó la piedra luminosa entre Y=16 y Y=111 en tres chunks del Nether con semilla 20261119. [JAR publicado y hash](../../worldgen-artifacts.lock)

| Chunk | Fabric, control → original | Pumpkin, control → original |
| --- | ---: | ---: |
| (1, 1) | 1 → 14 | 1 → 14 |
| (25, −14) | 1 → 27 | 1 → 30 |
| (−30, 32) | 0 → 0 | 0 → 0 |

La generación con el recurso original se conservó tras reiniciar. La muestra de piedra del Overworld mantuvo el mismo recuento en cada motor. Pumpkin arrancó con FreshGreeting en caché nativa, con `PATH` vacío y sin JVM. Los JAR de prueba original y de control tienen SHA-256 `40b11cf955a9b5d49d8f6585f31e96ea2c07888813877d51ed497b3195f18c9b` y `cbb3c8c1db99a3ce7e008c27eae115eda70bb6a4e2c9cfd00c637c6ce9a0f2ea`, respectivamente.

## Manantiales desde JARs Fabric

El cargador interpreta `minecraft:spring_feature` por su tipo de recurso. Convierte el estado del fluido a un estado de bloque, resuelve los bloques válidos y conserva el tipo de fluido para programar su tick al generar. El host recupera los ticks pendientes cuando el chunk se activa. [Parche del host aislado](experiments/fabric-spring-features.patch)

Con semilla 20261119 se extrajo intacto `data/minecraft/worldgen/feature/spring_closed.json` de Amplified Nether 1.3.0. Un JAR de prueba redirigió la colocación `spring_closed` del mod a esa definición. El control conservó la colocación y usó `no_op`. Fabric 26.3 y Pumpkin coincidieron en las posiciones y estados de todos los bloques de lava entre Y=16 e Y=111 de los tres chunks muestreados.

| Chunk del Nether | Lava con el control | Lava con el recurso original |
| --- | ---: | ---: |
| (1, 1) | 916 | 930 |
| (25, −14) | 252 | 272 |
| (−30, 32) | 28 | 54 |

El estado original se materializó como lava de nivel cero y se conservó al reabrir el mundo en ambos servidores. El ensayo inicial de Pumpkin guardó los ticks pendientes de 19, 23 y 28 posiciones en esos chunks. Después de registrar los ticks al activar el chunk, quedaron cero tras el reinicio, igual que en Fabric. Pumpkin cargó FreshGreeting desde caché nativa con `PATH` vacío y sin JVM. El inventario del JAR publicado completo superó las definiciones de manantiales y llegó a los [ajustes de ruido del Nether](#reemplazo-de-ajustes-de-ruido-vanilla).

## Decoraciones de bioma en JARs Fabric

El inventario registra decoraciones configuradas de tipo `minecraft:chorus_plant` y decoraciones colocadas con namespace propio. Resuelve el identificador de la decoración configurada y las listas de los biomas entre JAR. Pumpkin usa el orden del generador de la dimensión, conserva la semilla por paso y ejecuta `count_on_every_layer` con su filtro de bioma. El cargador omite `worldgen/configured_surface_builder` porque Minecraft 26.3 carece de ese registro.

La prueba distribuyó los dos JSON originales de `nullscape:chorus_plant` en JAR distintos y añadió un bioma de ensayo en el paso de vegetación. En cuatro chunks de la dimensión con semilla `881`, Pumpkin generó 827 bloques de planta o flor de chorus, y Fabric 26.3 generó 868. Coincidieron todos los estados de tres chunks decorados y de los cuatro controles, que quedaron sin chorus. En `(0,0)` hubo 57 diferencias en las tres columnas más próximas al borde oeste. Cambiar el orden de carga de los vecinos en Fabric también modificó sus bordes, aunque persistió la diferencia de `(0,0)` frente a Pumpkin. El resultado se conservó al reabrir el mundo con FreshGreeting desde caché y sin JVM en el servidor. Cambiar el conteo de colocación de 8 a 9 impidió reabrir una copia y preservó sus 40 archivos.

## Parches de vegetación y columnas en JARs Fabric

Hybrid traduce `vegetation_patch`, `block_column`, `simple_block` y `no_op` a los generadores de Pumpkin. Admite decoraciones configuradas inline, decoraciones colocadas anidadas, proveedores de estados simples o ponderados y filtros por bloque o etiqueta. Las decoraciones anidadas pueden referenciar por ID una configuración de otro JAR. El host incorpora la configuración referenciada y los miembros de las etiquetas a la huella de las decoraciones propias que usa el bioma.

Los ensayos distribuyeron en JAR separados las definiciones originales `nullscape:crystal/amethyst` y `nullscape:crystal/crying` y sus etiquetas, y las activaron desde un bioma de prueba. Se compararon cuatro chunks decorados y cuatro de control por ensayo con Fabric 26.3, semilla `881`. Coincidieron los 524.288 estados de bloque. Cada motor colocó 1.079 bloques de amatista, 985 de obsidiana y 109 de obsidiana llorosa en las mismas posiciones. Los controles quedaron sin esos bloques. Pumpkin ejecutó el ensayo con un cliente Fabric, FreshGreeting activo y sin JVM en el servidor.

Los bloques de amatista coincidieron tras reabrir el mundo con la caché AOT. También se reabrió un mundo de chorus guardado por la versión anterior. En sendas copias del mundo de amatista, cambiar el alcance vertical de la decoración o retirar `end_stone` de la etiqueta provocó el rechazo del arranque y preservó sus 40 archivos.

## Geodas en JARs Fabric

El lanzador reconoce `minecraft:geode` por el tipo del recurso. Resuelve sus etiquetas de bloques y sus proveedores de estados, incluidos `minecraft:noise` y `minecraft:dual_noise`. El host inicializa el ruido de la geoda con la semilla del mundo y conserva la secuencia aleatoria de colocación. [Parche del host aislado](experiments/fabric-geodes.patch)

El ensayo repartió los JSON originales `asteroid.json`, `asteroid_special.json` y `end_bottom.json` de Nullscape 2.0.1 en JARs de datos. Un JAR de prueba los activó en dimensiones aisladas con semilla `881`. Se compararon los estados entre Y=0 e Y=127 de 36 chunks por dimensión contra Fabric 26.3. El asteroide normal coincidió en todos los estados comparados y ambos servidores colocaron 3.717 bloques por encima del terreno base. En la variante especial, Fabric colocó 8.184 y Pumpkin 8.167. Las 17 diferencias estaban en el chunk `(2, 2)`, con piedra negra en Fabric y aire en Pumpkin. El control coincidió y quedó sin bloques por encima del terreno base.

El cliente Fabric 26.3 visitó las tres dimensiones y recibió los mensajes de FreshGreeting. La comparación se repitió tras reabrir el mismo guardado y reutilizar el módulo nativo del plugin con `PATH` vacío. El servidor funcionó sin JVM durante ambos arranques.

En una partida nueva de Fabric con los mismos recursos y semilla, se invirtió el orden de carga de los cuatro chunks solicitados de cada dimensión, de `(0, 0), (1, 0), (0, 1), (1, 1)` a `(1, 1), (0, 1), (1, 0), (0, 0)`. Los 17 bloques pasaron a ser aire en Fabric y los estados de los 108 chunks comparados coincidieron con el guardado de Pumpkin. El resultado de la variante especial depende del orden de carga en Fabric.

El inventario del JAR completo supera las dos geodas. [Selectores de decoraciones](#selectores-aleatorios-en-jars-fabric)

## Selectores aleatorios en JARs Fabric

Hybrid carga `minecraft:random_selector` con ramas por ID o definidas inline. Pumpkin evalúa las probabilidades en orden y ejecuta la primera rama seleccionada. Usa el valor por defecto cuando ninguna rama resulta seleccionada. La generación admite proveedores de enteros constantes, uniformes, sesgados hacia el mínimo y ponderados en `minecraft:count`. Las referencias entre JAR forman parte de la huella que se valida al reabrir el mundo.

Con semilla `881`, una prueba repartió entre dos JAR un selector con una rama por ID, una inline y un valor por defecto por ID. Fabric 26.3 y el host nativo colocaron 110 bloques de cuarzo, 163 de redstone y 149 de oro en las mismas posiciones. En una segunda dimensión, la rama elegida siempre ejecutó `no_op` y el valor por defecto quedó sin colocar diamante. Una tercera dimensión sirvió de control. Coincidieron los 3.538.944 estados comparados en 108 chunks, al generar y después de reabrir el mundo con un cliente Fabric, FreshGreeting desde caché y sin JVM en el servidor.

En dos copias del mundo, sustituir el cuarzo por hierro en el JAR de la rama o introducir un ciclo entre el selector y la rama rechazó el arranque. Los hashes de los 48 archivos de cada guardado se conservaron. El host también reabrió el mundo de geodas generado con el contrato anterior.

Los dos pares de definiciones de isla `end_island_decorated` de Nullscape 2.0.1, con sus conteos ponderados originales, se cargaron en el mismo ensayo. El bioma de prueba activó el selector del ensayo. [Árboles dentro de selectores](#árboles-en-jars-fabric)

## Directorios anteriores a 1.21 e iconos con componentes

Minecraft 1.21 renombró al singular los directorios `advancements`, `recipes`, `loot_tables`, `predicates`, `item_modifiers`, `functions`, `structures` y las etiquetas `tags/blocks`, `tags/items`, `tags/entity_types`, `tags/fluids`, `tags/game_events` y `tags/functions`. Minecraft 26.3 ya no lee los plurales, que muchos paquetes conservan para versiones antiguas junto a las copias nuevas. El lector los omite igual que el juego. El icono de los avances sigue ahora el códec `ItemStackTemplate`, con `id`, `count` y `components`. El host lo decodifica con los códecs de componentes de Pumpkin y rechaza los componentes que no reconoce. `ItemStack::to_nbt` omite el parche vacío, como `ItemStack.CODEC`, así que `/data get` y los guardados dejan de escribir `components:{}`. [Parche del host aislado](experiments/java-item-stack-empty-components.patch)

El JAR publicado de Nether Gold Ore Drops Raw Gold 1.4 combina los directorios antiguos con superposiciones para 26.3, un icono de cabeza con `minecraft:profile` y la sustitución de la tabla de botín vanilla del mineral de oro del Nether. [Artefacto fijado](../../worldgen-artifacts.lock) Fabric 26.3 y Pumpkin coincidieron en el arranque inicial y al reabrir el mismo mundo. Romper tres veces el mineral con `setblock … destroy` soltó una unidad de `raw_gold` en lugar de pepitas. El cliente recibió los mismos iconos de `global:root` y `raw_nether_gold:about_raw_nether_gold`. Pumpkin ejecutó SimpleJoinMessages desde caché con `PATH` vacío y sin JVM.

## Etiquetas de estructuras y botín de contenedores

El lector acepta `tags/worldgen/structure/`, también para ampliar etiquetas vanilla. El host resuelve los miembros contra las estructuras vanilla, las de los JAR y otras etiquetas, con los miembros obligatorios comprobados, y los publica para `/locate`, los predicados de ubicación y las demás consultas de etiquetas de estructuras. El registro `worldgen/structure` no se sincroniza con el cliente. [Parche del host aislado](experiments/fabric-structure-tags.patch)

Con el JAR publicado de Thuns Structures 1.3.4 y un JAR de ensayo que añade `thunstructures:windmill` a `minecraft:village` y define una etiqueta propia, Fabric 26.3 y Pumpkin devolvieron las mismas posiciones para `/locate structure #example:thuns`, `#minecraft:village` y `thunstructures:windmill` desde `0 64 0`, en el arranque inicial y al reabrir el mundo. `thunstructures:castle` y `minecraft:village_plains` dieron posiciones distintas en los dos servidores sin intervenir ninguna etiqueta. Esa diferencia está en la búsqueda de `/locate` de Pumpkin y queda pendiente.

La prueba de botín reveló tres divergencias del motor, ya corregidas. Pumpkin no tenía `minecraft:set_instrument`, que el analizador descartaba en silencio, también en los cofres vanilla de los puestos de saqueadores. Al romper un cofre sin abrir con tabla de botín, Pumpkin soltaba el cofre vacío, mientras que `Containers.dropContents` desempaqueta antes el botín con `getItem`. Para una semilla distinta de cero, Pumpkin generaba con Xoroshiro, cuando `LootContext.Builder.withOptionalRandomSeed` usa `RandomSource.create`, el generador Java heredado. Además volvía a sembrar un generador nuevo para repartir las ranuras, en lugar de continuar el de las tiradas como `LootTable.fill`. `set_instrument` elige un elemento con una sola llamada a `nextInt` y conserva sin parche el instrumento predeterminado del cuerno. El generador de código emite la nueva función para las tablas vanilla, y el script de construcción regenera `loot_table` junto a los demás datos. Así las tablas vanilla incluyen también `enchant_randomly`, que una serie anterior admitía en el analizador sin regenerarlas. [Parche del host aislado](experiments/java-container-loot.patch)

Se rompieron con `setblock … destroy` cofres con la tabla original `thunstructures:spruce` y las semillas 1, 2, 3, 4, 5 y 881. Fabric y Pumpkin soltaron los mismos objetos, cantidades e instrumentos de cuerno en las seis semillas, en el arranque inicial y al reabrir el mundo. Las pilas se compararon por totales porque las entidades de objeto se fusionan con el tiempo. `/data get` de Pumpkin escribe las claves de componentes sin comillas, una diferencia de formato del comando. Pumpkin ejecutó SimpleJoinMessages desde caché con `PATH` vacío y sin JVM. [Artefacto fijado](../../worldgen-artifacts.lock)

## Árboles en JARs Fabric

El cargador convierte los recursos `minecraft:tree` a la configuración de árboles de Pumpkin. Admite troncos rectos, gigantes, bifurcados y curvos con un estado simple y follajes de arbusto, pino y acacia. El tamaño de dos capas conserva los valores predeterminados de Minecraft. El proveedor de suelo admite reglas, negación de predicados y etiquetas de bloques. Los miembros de las etiquetas referenciadas forman parte de la huella del bioma. El decorador de musgo pálido admite probabilidades en tronco y hojas con probabilidad de suelo igual a cero. `no_op` acepta los demás campos de su configuración como en Minecraft. [Parche de visibilidad del host aislado](experiments/fabric-tree-size.patch)

Se cargaron las nueve configuraciones de árbol extraídas de Nullscape 2.0.1 junto con su selector original `glowstone/roots.json`. Un ensayo de arranque registró los nueve árboles como decoraciones colocadas. Los biomas de la prueba de generación activaron el árbol recto y el gigante de ese selector en dimensiones separadas con semilla `881`. Fabric 26.3 y Pumpkin colocaron los mismos 802 y 1.039 bloques de piedra negra, 44 y 131 de piedra luminosa de tronco y 11 y 40 debajo del tronco. Los 108 chunks de ambas dimensiones y del control coincidieron en los 3.538.944 estados comparados entre Y=0 e Y=127.

Se obtuvo el mismo resultado tras reabrir el mundo con un cliente Fabric y FreshGreeting desde la caché AOT. El servidor nativo funcionó sin JVM. Añadir piedra del End a la etiqueta de bloques protegidos bajo el tronco provocó el rechazo al reabrir una copia y conservó los hashes de sus 48 archivos. El host reabrió también el mundo de selectores del contrato anterior.

El JAR completo supera `glowstone/roots.json`. [Vetas y reemplazos dentro de selectores](#vetas-y-reemplazos-en-jars-fabric)

### Setas gigantes de The Dreaming Realm

El cargador registra raíces de mangle y los decoradores `shelf_mushroom` y `attached_to_leaves`. Reutiliza las raíces y el decorador de follaje de Pumpkin. El [parche del motor aislado](experiments/fabric-mushroom-trees.patch) añade el decorador de repisas y toma el estado de anegado de la posición donde se coloca la raíz.

Se empaquetó sin editar `data/dream_shelter/worldgen/feature/big_mushroom.json` del JAR publicado de The Dreaming Realm 1.4.1. El recurso tiene SHA-256 `85dcb39107a6b26080f2e0786697b20d2f0162b87e306ebe0e67a5923307b7aa`. Con semilla 881 y una colocación de prueba en el centro de cada chunk, Fabric 26.3 y Pumpkin coincidieron en los estados de bloque entre Y=80 e Y=112 de 36 chunks decorados y 36 de control. Coincidieron los 690 tallos, 1.448 bloques de follaje luminoso, 197 bloques de musgo colgante y 43 setas de repisa, incluidas la edad y orientación de estas últimas. Los estados se conservaron al reiniciar con SimpleJoinMessages desde la caché AOT, sin JVM en el servidor Pumpkin. Una variante que pedía raíces anegadas sobre terreno seco generó y conservó 32 raíces secas en los cuatro chunks revisados.

La colocación dispersa de dos intentos por chunk produjo setas en ambos servidores y cada uno conservó su guardado. La paridad de esa distribución y de los casos que cruzan bordes de chunk sigue pendiente.

El cargador también conecta `trunk_vine` al decorador existente de Pumpkin. Se empaquetó sin editar `data/dream_shelter/worldgen/feature/huge_red_mushroom.json` con SHA-256 `959937aaa8c9ee9b67811fd5f5ff7381784eee4b1fe2b1d908e3a2cab3ac00eb`. Con semilla 881, colocación centrada y ticks aleatorios desactivados, coincidieron los estados de 36 chunks decorados y 36 de control entre Y=80 e Y=112. Se contaron 438 tallos, 1.260 bloques de seta roja y 484 enredaderas con la misma orientación. Los estados se mantuvieron al reiniciar junto a SimpleJoinMessages en caché y sin JVM en el servidor Pumpkin.

### Ramas y follaje de The Dreaming Realm

El cargador traduce `cherry_trunk_placer` y `fancy_foliage_placer` a los generadores existentes de Pumpkin. Se probó el recurso intacto `data/dream_shelter/worldgen/feature/very_fancy_oak.json`, con SHA-256 `10b8b98a69324678ebad9db2dcfdb314c727d0a9e1d99454153f9e94816c4579`. Con semilla 881, colocación centrada y ticks aleatorios desactivados, Fabric 26.3 y Pumpkin coincidieron en 910 bloques de tronco, 144 de madera, 1.700 enredaderas y 62 repisas, incluidas sus posiciones y estados. Coincidieron las posiciones de 6.400 hojas, pero 1.435 tenían un valor distinto de `distance`. El musgo difería en 15 posiciones. Los 36 chunks de control coincidieron y cada servidor conservó todos los estados comparados en los 72 chunks tras reiniciar. Pumpkin reutilizó el módulo de SimpleJoinMessages sin JVM.

Al repetir la prueba con `tick freeze` en Fabric antes de generar los chunks, las diferencias frente a Pumpkin bajaron a 67 estados de hoja. Se mantuvieron las 15 diferencias de musgo. La comparación de hojas depende de los ticks programados además del cálculo inicial del generador.

### Filtro de profundidad de agua en JARs Fabric

El adaptador conecta `surface_water_depth_filter` al modificador de Pumpkin que resta la altura del fondo oceánico a la de la superficie y compara el resultado con `max_water_depth`. El lector acepta el rango entero de Java.

Se probó la colocación original `data/dream_shelter/worldgen/placed_feature/huge_red_mushroom.json` de The Dreaming Realm, con SHA-256 `7630a3cf8e8fdf6cda37ebe23594f9aa765075023ffd445aa9cae4992fcb2222`. El JAR de prueba vinculó esa colocación a un bloque de esmeralda para aislar el filtro del crecimiento del árbol. Con semilla 881 se compararon 36 chunks por dimensión en Fabric 26.3 y Pumpkin. Ambas instancias colocaron los mismos 576 bloques de esmeralda en terreno seco y preservaron los 73.728 bloques de agua de la dimensión inundada con el filtro activo. Al retirar el filtro del control inundado aparecieron 576 bloques de esmeralda en las mismas posiciones en ambos servidores. Se verificó el guardado tras reiniciar y la reutilización de SimpleJoinMessages sin JVM en Pumpkin.

### Predicados de supervivencia en JARs Fabric

`would_survive` usa las reglas de colocación del bloque de Pumpkin. El lector admite un ID o un estado con propiedades y un desplazamiento entre −16 y 16 en cada eje.

Se usó la colocación intacta `data/dream_shelter/worldgen/placed_feature/trees_decayed.json` de The Dreaming Realm, con SHA-256 `5d23ea43ef755a7356fa01593e7a63c1826a8fda72a3d4aae22901edd790ea44`. El ensayo conservó el predicado del brote de cerezo y usó un marcador de esmeralda como resultado de la colocación. Sobre tierra coincidieron los 360 marcadores en Fabric 26.3 y Pumpkin. Sobre piedra del End, ambos rechazaron todas las colocaciones. En un control de piedra del End sin el predicado aparecieron 365 marcadores en las mismas posiciones. Se compararon 108 chunks en total con semilla 881. Los resultados persistieron al reiniciar y Pumpkin reutilizó SimpleJoinMessages sin JVM.

### Anegado de estructuras jigsaw en JARs Fabric

El adaptador transmite `apply_waterlogging` e `ignore_waterlogging` al generador de estructuras de Pumpkin. Cuando se omite `liquid_settings`, el generador aplica el anegado.

En la prueba con semilla 881, un JAR instaló una plantilla con una losa de roble en tres dimensiones inundadas. Fabric 26.3 y Pumpkin colocaron seis losas en las mismas coordenadas de cada dimensión. Las losas con `apply_waterlogging` y las del perfil por defecto conservaron `waterlogged=true`. Las de `ignore_waterlogging` conservaron `waterlogged=false`. Se compararon 108 chunks al arrancar y tras reiniciar con SimpleJoinMessages en caché y sin JVM en Pumpkin.

El [parche del host aislado](experiments/fabric-jigsaw-liquid-overrides.patch) permite que un elemento individual, incluido el formato antiguo, sustituya el ajuste de su estructura con `override_liquid_settings`. El ensayo usó el pool intacto `dream_shelter:cloud` de The Dreaming Realm 1.4.1, con SHA-256 `b726bb815db148e74d2c974b8c74c37235d8213162165430b24da60ab6f3db4f`, y una plantilla de prueba con losas. Los 18 bloques de los tres casos coincidieron en posición y estado con Fabric 26.3 antes y después de reiniciar. Se comprobó la precedencia en ambos sentidos y el valor heredado cuando el elemento omite el campo.

### Anillos concéntricos de estructuras Fabric

El [parche del host aislado](experiments/fabric-concentric-rings.patch) conserva las posiciones por conjunto y dimensión. La búsqueda usa los biomas preferidos declarados en el JAR y el muestreador de la dimensión. Para los conjuntos añadidos, `/locate structure` comprueba si la estructura se puede generar en cada posición candidata.

Con semilla 881 se cargaron juntos los JSON intactos de `island_hint1` y `island_hint2` de The Dreaming Realm 1.4.1. El JAR de prueba usó una losa de roble anegada como plantilla para aislar la colocación de los conjuntos. Con un bioma fijo, Fabric 26.3 y Pumpkin localizaron y generaron las dos losas en `(32, 89, -128)` y `(0, 89, -240)`. Con una fuente climática explícita de un bioma, las coordenadas coincidieron en `(32, 89, -160)` y `(0, 89, -272)`. Los resultados se conservaron tras reiniciar. Pumpkin reutilizó SimpleJoinMessages sin JVM. Queda comparar la selección de biomas en terreno con varios biomas y probar las estructuras completas del mod.

### Estructuras en el origen de una dimensión

El cargador admite `dimension_origin` como tipo de colocación. El [parche del host aislado](experiments/fabric-dimension-origin.patch) conecta esa variante al generador de ruido. Usa el chunk inicial que obtiene del muestreador de aparición de Pumpkin cuando los ajustes nativos definen objetivos de aparición. Con la lista vacía, el origen es el chunk `(0, 0)`.

Se probó el conjunto intacto `data/dream_shelter/worldgen/structure_set/main_island.json` de The Dreaming Realm, con SHA-256 `51eb0ad255283a1be2c022aa6dfe104ced50e664f10ac2736bd920c0c7593413`. El JAR de prueba empleó una losa anegada para aislar la colocación. Fabric 26.3 y Pumpkin generaron la losa en `(0, 89, 0)` y los dos controles con biomas distintos quedaron vacíos. Se compararon 108 chunks al arrancar y al reabrir con SimpleJoinMessages en caché y sin JVM en Pumpkin.

Después se cargaron el conjunto, la estructura, el pool y la plantilla NBT originales de la isla principal dentro de una dimensión de prueba. En los 36 chunks examinados se compararon posiciones y estados de losas de toba, bloques de hierro y barreras. Los 108 bloques de la muestra coincidieron con el límite en Y=127. Al ampliar la altura de la dimensión aparecieron 109 bloques coincidentes, incluida la barrera adicional en Y=128. Se compararon también los IDs de bloque de las 534.528 posiciones entre Y=87 e Y=144. Los dos servidores guardaron 49 entidades `block_display`, siete `marker` y un esqueleto en la zona. Las entidades de exposición y los marcadores conservaron las mismas coordenadas. Los IDs de bloque y los recuentos de entidades coincidieron antes y después de reiniciar. Quedan la comparación de todas las propiedades y datos de entidades, la generación en la dimensión plana de Purgatorio y la prueba con objetivos de aparición no vacíos.

## Vetas y reemplazos en JARs Fabric

El cargador traduce `minecraft:ore` y `minecraft:netherrack_replace_blobs` a los generadores de Pumpkin. Las vetas admiten reglas por bloque, estado o etiqueta, probabilidades, intervalos de altura, composición de reglas y descarte junto al aire. El host incluye los miembros de las etiquetas en la huella del mundo. El parche del motor compara IDs de bloque al evaluar `random_block_match` y ajusta la posición inicial de los reemplazos al rango vertical de la dimensión. [Parche del host aislado](experiments/fabric-ore-replacements.patch)

El ensayo usó `glowstone/roots_first.json` y `tags/block/end_stone.json` de Nullscape 2.0.1, intactos. Se activó el selector en un bioma de prueba con semilla `881`. En los 36 chunks comparados, Fabric 26.3 colocó 1.815 bloques de piedra negra y Pumpkin 1.820. Las cinco diferencias se concentraron en el chunk `(-2, 3)` en el borde de la zona. Invertir el orden de las cuatro solicitudes centrales en Fabric mantuvo la diferencia. Solicitar antes el chunk exterior `(-3, 4)` en Fabric cambió la distribución de piedra negra y produjo 92 diferencias frente al mismo guardado de Pumpkin.

En la misma dimensión, el ensayo de una veta por etiqueta e intervalo de altura colocó 7.159 bloques de mineral de hierro en las mismas posiciones. En otra dimensión, la configuración original de reemplazo incluida en el selector cambió 72 bloques a piedra luminosa con radio cero. El control quedó sin decoraciones. Se compararon 3.538.944 estados en 108 chunks. La reapertura del mundo con el cliente Fabric, FreshGreeting desde caché y sin JVM en el servidor reprodujo el resultado. Cambiar los miembros de la etiqueta de la veta rechazó la apertura de una copia y conservó los hashes de sus 48 archivos.

El JAR completo supera `glowstone/roots_first.json`. [Decoraciones de sculk](#sculk-y-crecimiento-en-caras-en-jars-fabric)

## Sculk y crecimiento en caras en JARs Fabric

El cargador reconoce estados simples escritos directamente en los campos de proveedor, como `{"id":"minecraft:sculk"}`. Pumpkin ejecuta `multiface_growth` para líquenes y vetas de sculk, con soportes definidos por bloque o etiqueta, y ejecuta `environment_scan` con el predicado `solid` y `offset` con proveedores enteros. La colocación de la veta original combina dos conteos para hacer 5.120 intentos.

Se conservaron los cuatro JSON originales de decoración y colocación de `infestation/sculk_related` y `infestation/sculk_vein` de Nullscape 2.0.1. Biomas de prueba los ejecutaron en dimensiones separadas con semilla `881`. En 36 chunks por dimensión, Pumpkin generó 152 sensores, 4 catalizadores y 4.293 vetas. Fabric 26.3 generó 148 sensores, 5 catalizadores y 4.311 vetas. Hubo 225 diferencias de colocación y 42 diferencias de representación de propiedades en sensores y catalizadores coincidentes. Las vetas en ambos servidores tenían la cara inferior activa y hubo 96 diferencias de posición. El control coincidió.

Invertir el orden de carga en una partida nueva de Fabric cambió 201 posiciones de sensores y catalizadores y 25 de vetas respecto a la primera partida de Fabric. La reapertura de Pumpkin con el cliente Fabric y FreshGreeting desde caché mantuvo el resultado nativo sin JVM en el servidor. En una copia, cambiar el segundo conteo de la veta de 20 a 19 rechazó el arranque y conservó los hashes de los 48 archivos del mundo. El host reabrió también el mundo de vetas del contrato anterior.

El inventario del JAR completo supera las decoraciones de sculk. [Enredaderas de Nullscape](#enredaderas-y-propiedades-enteras-en-jars-fabric)

## Enredaderas y propiedades enteras en JARs Fabric

El host usa el proveedor `minecraft:randomized_int` de Pumpkin para variar una propiedad entera. Antes de abrir el mundo, verifica el intervalo contra los estados de los bloques que puede emitir la fuente simple, ponderada o de ruido. Los filtros admiten `minecraft:all_of` y evalúan sus predicados en orden. La cadena de Nullscape evalúa 3.840 posiciones iniciales y repite 64 veces solo las que pasan el primer filtro.

Con semilla `881` se activaron los dos JSON intactos de `infestation/twisting_vines` de Nullscape 2.0.1 en una dimensión de prueba sobre bloques de verruga distorsionada. En 36 chunks, Fabric 26.3 generó 7.410 puntas y 14.344 tallos. Pumpkin generó 7.426 puntas y 14.401 tallos. Ambos obtuvieron todas las edades entre 17 y 25. Hubo 23.820 diferencias de estado o posición. En Fabric, invertir el orden de carga produjo 23.521 diferencias frente a su propio primer guardado. Ambos controles coincidieron. La reapertura con la caché AOT y FreshGreeting conservó 7.426 puntas. Con los ticks aleatorios activos se observaron 31 tallos adicionales y cambios en la distribución de edades.

Un segundo ensayo mantuvo intacta la columna original y la colocó una vez por chunk a Y=88, con los ticks aleatorios desactivados en ambos servidores. Las 36 puntas y los 73 tallos coincidieron en posición y edad con Fabric, junto con los estados de ambos controles. Los 1.179.648 estados de la dimensión decorada de Pumpkin coincidieron antes y después de reabrir el guardado con FreshGreeting desde caché y sin JVM en el servidor.

El host rechazó una edad de 26 y rechazó reabrir un guardado con un máximo cambiado de 25 a 24. Cada ensayo conservó los hashes de los 48 archivos de la copia del mundo. Se reabrió también el mundo de sculk del contrato anterior.

El inventario del JAR completo supera la enredadera. [Parches de vegetación por referencia](#parches-de-vegetación-por-referencia-en-jars-fabric)

## Parches de vegetación por referencia en JARs Fabric

El campo `vegetation_feature` acepta una definición inline o una decoración colocada por ID. El host usa el registro de Pumpkin para resolver las referencias entre JAR e incorpora sus dependencias a la huella del mundo. `noise_based_count` usa el ruido de bioma de Pumpkin, admite multiplicadores negativos y comprueba su contribución al límite de candidatos. [Parche del host aislado](experiments/fabric-named-vegetation.patch)

Se distribuyeron entre dos JAR los cuatro JSON originales del parche `shadow/bone_trees1` y su decoración `shadow/bone_tree` de Nullscape 2.0.1, además de la etiqueta original de coral. En un bioma de prueba con semilla `881` y terreno de coral de tubo muerto, el parche reemplazó parte del suelo por coral de fuego muerto y generó árboles de hueso con musgo. En 36 chunks decorados, Pumpkin generó 692 bloques de hueso, 181 de coral de fuego muerto y 2.837 de musgo colgante. Fabric 26.3 generó 686, 189 y 2.411, respectivamente. El primer ensayo midió 4.445 diferencias de posición o representación del estado. En ambos controles coincidieron los estados guardados.

La reapertura de Pumpkin con el cliente Fabric, FreshGreeting desde caché y sin JVM reprodujo los resultados comparados. Cambiar la decoración referenciada, retirar su ID o crear un ciclo impidió reabrir tres copias del mundo y conservó los hashes de sus 48 archivos. El host reabrió también el mundo de enredaderas del contrato anterior.

El inventario del JAR completo supera los parches por referencia. [Colocación de cristales](#colocación-de-cristales-en-jars-fabric)

## Colocación de cristales en JARs Fabric

Los JSON de decoraciones configuradas y colocadas admiten hasta 64 KiB por entrada. El host admite `simple_random_selector` con una lista no vacía de decoraciones inline o por ID, `any_of` para predicados de bloque y `heightmap` para seleccionar la altura de colocación. El selector usa el registro de Pumpkin y aplica la misma resolución de referencias y huellas de mundo que los demás selectores. [Parche del host aislado](experiments/fabric-simple-random.patch)

El ensayo usó los JSON intactos de Nullscape 2.0.1 `crystal/crystal.json` y `crystal/crystal2.json`, de 53.612 y 53.564 bytes. Ambos se ejecutaron sobre terreno de amatista con semilla `881` y ticks aleatorios desactivados. En los 36 chunks comparados de `crystal2`, Pumpkin y Fabric 26.3 colocaron 51 bloques de aire de cueva en las mismas posiciones y coincidieron en todos los estados. El control también coincidió en 36 chunks. En los 20 chunks comunes de `crystal`, Pumpkin colocó 258 bloques de luz y Fabric 72. Se observaron 4.719 diferencias de estado en esa parte del ensayo.

Al invertir el orden de carga en una partida nueva de Fabric, la comparación para `crystal` tuvo 36 chunks comunes y 455 diferencias. En Pumpkin, reabrir el mundo conservó todos los estados de los 20 chunks que ya estaban completos y generó chunks adicionales. La sesión usó un cliente Fabric y FreshGreeting desde caché, sin JVM en el servidor.

Cambiar el conteo inicial de 16 a 15 rechazó la reapertura de una copia y conservó los hashes de los 48 archivos del mundo. El host reabrió el mundo de coral del contrato anterior. [Alturas de colocación sesgadas](#alturas-de-colocación-sesgadas-en-jars-fabric)

## Alturas de colocación sesgadas en JARs Fabric

El cargador admite `minecraft:biased_to_bottom` con anclas absolutas o relativas y `inner` positivo, con valor predeterminado 1. El host comparte el muestreo con los carvers. La prueba de secuencia comprobó 12 alturas y el siguiente número aleatorio de Java para `inner=1` y `inner=5`. Si el intervalo está vacío devuelve el mínimo y conserva la secuencia aleatoria. [Parche del host aislado](experiments/fabric-biased-heights.patch)

Se usaron los archivos originales de los dos asteroides de Nullscape 2.0.1, su etiqueta de bloques y el JSON de colocación original `float/asteroid.json`. En una dimensión aislada de semilla `881`, entre los chunks X=−42 a −37 y Z=102 a 107, el asteroide cambió 17.043 estados frente al control en Pumpkin y 17.045 en Fabric 26.3. Hubo 24 diferencias entre servidores, todas entre aire y piedra del End. El ensayo no generó la variante especial en la región comparada. En una segunda dimensión, un ensayo del proveedor con `inner=5` colocó 288 bloques de oro en las mismas coordenadas y entre Y=16 e Y=59. Los 36 chunks de esa dimensión y los 36 de control coincidieron con Fabric.

Los 108 chunks de Pumpkin conservaron todos sus estados al reabrir el mundo con un cliente Fabric, FreshGreeting desde caché y sin JVM en el servidor. Cambiar `inner` de 1 a 5 en la colocación del asteroide impidió reabrir una copia y conservó los hashes de los 39 archivos del guardado. El host reabrió el mundo de cristales del contrato anterior. El inventario del JAR completo supera la colocación del asteroide y se detiene en el predicado `minecraft:replaceable` de `data/nullscape/worldgen/placed_feature/glowstone/roots.json`.

## Predicados de colocación y desplazamientos acotados

El cargador admite `replaceable`, `inside_world_bounds` y el proveedor entero `clamped`. El host reutiliza sus implementaciones de Pumpkin. El validador rechaza intervalos invertidos de `clamped` e intervalos de muestreo que desbordan un entero de Java.

Los JSON originales de `glowstone/roots` de Nullscape 2.0.1 se ejecutaron sobre una superficie de piedra negra en una dimensión de prueba con semilla `881`. En 36 chunks, Pumpkin colocó 222 bloques de piedra luminosa y Fabric 26.3 colocó 217. Se observaron 79 diferencias de estado entre aire, piedra negra y piedra luminosa. En una segunda dimensión, ambos servidores colocaron 144 bloques de oro en las mismas posiciones entre Y=108 e Y=111. El predicado con desplazamiento de 16 bloques descartó todos los diamantes por superar el techo de la dimensión. Los 36 chunks de esa dimensión y los 36 del control coincidieron con Fabric.

Se reabrieron los 108 chunks sin cambios de estado con un cliente Fabric y FreshGreeting desde caché. El arranque en caliente usó `PATH` vacío y se comprobó la ausencia de la JVM en el proceso del servidor. El inventario del JAR publicado supera `glowstone/roots.json` y se detiene al leer el selector anidado de `highland/glowstone_tree.json`.

## Reemplazo de un bloque en JARs Fabric

El cargador admite `minecraft:replace_single_block` dentro de selectores y como decoración directa. Comparte con `ore` el validador de reglas y la resolución de bloques, estados y etiquetas. El host ejecuta la decoración de Pumpkin con el orden de las reglas que declara el JAR.

El ensayo incluyó el JSON intacto de `highland/glowstone_tree.json` de Nullscape 2.0.1. Una decoración de prueba usó el reemplazo y el desplazamiento vertical de su primera rama, con una colocación a altura fija sobre una superficie de piedra negra. Fabric 26.3 y Pumpkin colocaron 282 bloques de piedra luminosa en las mismas posiciones a Y=87. Coincidieron todos los estados comparados entre Y=0 e Y=127 en 108 chunks de las tres dimensiones de prueba.

Pumpkin conservó esos estados al reabrir el mundo con FreshGreeting desde caché, `PATH` vacío y sin JVM en el proceso del servidor. El inventario del JAR publicado acepta el selector intacto y se detiene en `minecraft:template` dentro de `data/nullscape/worldgen/placed_feature/infestation/spike/22_5.json`.

## Plantillas durante la generación en JARs Fabric

La decoración `minecraft:template` resuelve plantillas NBT entre JAR, selecciona por peso y aplica las rotaciones indicadas, o las cuatro de Minecraft si se omiten. El host prepara los estados rotados una vez por plantilla, comparte sus bloques entre decoraciones y añade el hash del NBT a la huella del bioma. El contrato actual cubre plantillas de una paleta sin entidades, bloques con NBT, bloques anegables ni procesadores.

Se activó el selector intacto `infestation/spike/22_5.json` de Nullscape 2.0.1 con sus NBT originales en una dimensión de prueba. Fabric 26.3 y Pumpkin colocaron 14.562 bloques de obsidiana en las mismas posiciones. Un segundo ensayo combinó dos plantillas originales con pesos distintos y una lista explícita de rotaciones. Coincidieron 12.976 bloques de obsidiana, incluida la última capa de la dimensión. Los 108 chunks comparados, incluido el control, coincidieron bloque por bloque entre Y=0 e Y=127. El parche convierte la altura exclusiva del mapa de superficie antes de recorrer las capas de iluminación del cielo. [Parche del host aislado](experiments/fabric-template-features.patch)

Pumpkin conservó los estados al reabrir los 108 chunks con FreshGreeting desde caché, `PATH` vacío y sin JVM en el proceso. Cambiar la obsidiana por obsidiana llorosa en una de las plantillas rechazó la reapertura de una copia y conservó los hashes de los 42 archivos del guardado. El inventario del JAR publicado supera los picos y llega al conteo de `shadow/basalt.json`.

## Conteos de colocación de Minecraft 26.3

El validador admite hasta 4.096 intentos por modificador `minecraft:count`, el rango del códec de Minecraft 26.3. Las pruebas rechazan 4.097 intentos en un modificador y cadenas sin filtros de rareza que superan 262.144 candidatos.

Los dos JSON originales de `shadow/basalt` de Nullscape 2.0.1 se cargaron con su conteo de 3.400 en un bioma de prueba. El filtro final produjo cero bloques de basalto adicionales sobre la superficie del ensayo en ambos servidores. Una segunda dimensión probó el máximo de 4.096 intentos con dispersión horizontal y alturas entre Y=90 e Y=120. Los 115.090 bloques de oro coincidieron en posición y los 108 chunks de las tres dimensiones, incluido el control, coincidieron bloque por bloque entre Y=0 e Y=127.

Pumpkin conservó esos estados al reabrir el mundo con FreshGreeting desde caché, `PATH` vacío y sin JVM en el servidor. El inventario del JAR publicado acepta `shadow/basalt.json` y se detiene en el límite combinado de `shadow/pillar.json`.

## Cadenas de colocación con filtros de rareza

La validación comprueba el producto máximo de candidatos tras cada modificador. Un filtro de rareza aumenta el margen de las etapas siguientes en proporción a su campo `chance`, con un multiplicador máximo de ocho. El techo absoluto para una cadena es de 2.097.152 candidatos aunque pasen todos los filtros. La ejecución de Pumpkin conserva el orden original y recorre las repeticiones con iteradores.

Las configuraciones y colocaciones intactas de `shadow/pillar` y `shadow/pillar_down` de Nullscape 2.0.1 se ejecutaron sobre una capa de coral muerto en dos dimensiones de prueba con semilla `881`. En 36 chunks por dimensión, Pumpkin generó 58.606 bloques de coral de burbuja y cuerno en el suelo y 51.149 en el techo. Fabric 26.3 generó 52.229 y 51.079, respectivamente. Hubo 16.449 diferencias de estado en el suelo y 13.825 en el techo. El control coincidió bloque por bloque. Los 108 chunks de Pumpkin conservaron sus estados tras reiniciar con FreshGreeting desde caché, `PATH` vacío y sin JVM en el servidor.

Un segundo ensayo mantuvo ambas cadenas intactas y sustituyó sus decoraciones configuradas por bloques marcadores. Los 176 bloques de oro y los 163 de diamante coincidieron en posición, sin diferencias en los 108 chunks. La divergencia se observa al ejecutar la decoración de vegetación.

Al invertir las cuatro solicitudes de carga de chunks por dimensión en una partida nueva de Fabric con la misma semilla y los mismos recursos, hubo 26.588 diferencias de estado en el suelo y 11.793 en el techo frente al primer ensayo de Fabric. El control volvió a coincidir. La comparación de los parches depende del orden de carga de la referencia.

En una ejecución, el proceso nativo alcanzó un máximo de 259.280 KiB de RSS al recorrer las tres dimensiones en frío y 206.704 KiB al reabrir el guardado. El recorrido de la dimensión de suelo consumió 16,49 segundos de CPU en frío y 5,05 segundos en caliente. Son mediciones del proceso completo durante ese ensayo.

El inventario del JAR publicado supera las dos cadenas de colocación y llega a `data/nullscape/worldgen/processor_list/disintegrate_20.json`.

## Procesadores y pools de estructuras en JARs Fabric

El lanzador descubre `worldgen/processor_list` y `worldgen/template_pool` en los JAR y comprueba las referencias a plantillas, procesadores y pools de respaldo. El host compila las reglas de bloque y registra sus listas y pools con los registros dinámicos de Pumpkin. Admite predicados de bloque, coincidencia aleatoria y coincidencia incondicional, además de entradas de pool vacías, simples y simples de legado. El ID de cada recurso se obtiene de su ruta. [Parche del host aislado](experiments/fabric-jigsaw-resources.patch)

Se arrancó con las cinco listas de procesadores, los seis pools y las 27 plantillas NBT originales de Nullscape 2.0.1, repartidas en JAR de datos. Un pool de prueba referenció el archivo intacto `disintegrate_20.json` de otro JAR. En Fabric 26.3 y Pumpkin, `/place jigsaw` colocó 80 bloques de hueso y un marcador de oro en el control. Con el procesador, se conservaron 73 bloques en la primera pieza y 69 en las otras dos. Coincidieron las posiciones y los estados, incluido el eje Y por defecto del hueso.

Se colocó una pieza tras `/reload` y otra tras reiniciar con FreshGreeting desde caché, `PATH` vacío y sin JVM en el servidor. El reinicio conservó las tres piezas anteriores. El inventario del JAR publicado supera los procesadores y llega a la definición de estructura `data/nullscape/worldgen/structure/crashed_ship.json`. [Generación automática](#nullscape-completo-en-el-end)

## Nullscape completo en el End

El host registra estructuras jigsaw de JAR con su propio ID antes de iniciar el mundo. Las definiciones de superficie aceptan biomas por nombre, lista o etiqueta, altura constante o uniforme y proyección a la superficie. Los conjuntos de estructuras usan las mismas claves para generar chunks y buscar desde `/locate structure`. Los conjuntos con estructuras dinámicas incorporan a su huella los JAR que aportan estructuras, plantillas, procesadores o pools. Añadir o cambiar uno de esos JAR obliga a validar esa composición al reabrir la partida. [Parche del host aislado](experiments/fabric-jigsaw-structures.patch)

Pumpkin arrancó directamente con el JAR publicado de Nullscape 2.0.1, con el SHA-256 fijado en `worldgen-artifacts.lock`. El ensayo de referencia usó Fabric Loader 0.20.1 y Fabric API 0.166.2+26.3. Con semilla `881`, desde X=1280 y Z=0 en el End, los dos servidores localizaron el barco en `(1696, -560)`, el esqueleto en `(2496, 128)` y la grieta en `(2576, 768)`.

En 25 chunks comunes por estructura, coincidieron en posición las 152 escaleras y 32 losas de purpur del barco y los 10 bloques de portal de la grieta. En la zona del esqueleto, Fabric guardó 391 bloques de hueso y Pumpkin 302, con 287 coincidencias y 119 posiciones presentes en un solo servidor. Se verificó la generación natural mediante el guardado Anvil. La visita automatizada del cliente confirmó la carga de las zonas del barco y del esqueleto. Para la grieta se verificaron la posición y los bloques del guardado. Queda comprobar el viaje entre portales. [Marcadores de la grieta y plantilla de retorno](#plantillas-de-retorno-de-nullscape-con-rotación)

Al reabrir el guardado en el servidor nativo con FreshGreeting desde caché, `PATH` vacío y sin JVM, se repitieron las tres búsquedas. Los bloques comprobados se conservaron en 49 chunks por estructura. Al bajar la profundidad jigsaw del barco de tres a dos en una copia del JAR, el host rechazó el guardado y conservó los hashes de sus 34 archivos.

En otro arranque, Pumpkin cargó los JAR originales de Nullscape, Clumps, Farmer’s Delight Refabricated y Tech Reborn junto a FreshGreeting. El proceso cargó seis módulos nativos sin JVM y localizó el barco en las mismas coordenadas. Esta prueba combinada cubre el arranque y la búsqueda.

## Plantillas de retorno de Nullscape con rotación

Los diez marcadores que acompañan a la grieta generada de forma natural coincidieron en posición y etiquetas con Fabric 26.3 y se conservaron al reiniciar. Para el portal de retorno, `/place template` admite las cuatro rotaciones de Minecraft alrededor de la coordenada indicada. Aplica la misma transformación a bloques y entidades, y comprueba que estén cargados los chunks que ocupa la plantilla antes de colocarla. [Parche del host aislado](experiments/fabric-place-template-rotation.patch)

Con el JAR publicado de Nullscape 2.0.1, Fabric y Pumpkin colocaron la plantilla intacta `nullscape:rift/return_shadow1` en sus cuatro orientaciones. Los 20 bloques de portal y los 20 marcadores `nullscape.rift_return` coincidieron en coordenadas, y los marcadores conservaron sus etiquetas. Pumpkin comprobó la colocación con un cliente Fabric y reabrió después el guardado con FreshGreeting desde caché y sin JVM en el servidor. La comparación de Anvil confirmó la persistencia de los bloques y los marcadores. Un intento en una zona descargada devolvió un error y no creó una región de entidades.

## Propagación del destino de la grieta

El árbol de comandos conserva las ramas `block`, `entity` y `storage` de `data modify … from` y `data modify … string`. La prueba copió el primer entero de `exit_portal` desde un bloque a almacenamiento, lo leyó como texto en un marcador y volvió a copiarlo desde la entidad. Antes del parche, el parser rechazaba los orígenes `block` y `entity`. [Parche del host aislado](experiments/fabric-data-command-sources.patch)

Se preparó un destino en una zona cargada del End y se escribió esa coordenada en uno de los diez bloques de portal generados por el JAR publicado de Nullscape. La función original de tick propagó el destino a los diez bloques y retiró sus marcadores en Fabric 26.3 y Pumpkin. Pumpkin ejecutó el ensayo con un cliente Fabric, FreshGreeting desde caché y sin JVM en el servidor.

Fabric construyó tres bloques de portal con el destino de vuelta en esa ejecución. Pumpkin conservó el único bloque de destino que preparaba la prueba. El host de ese ensayo rechazaba `execute store result score #random nullscape.temp run random value 1..12`, que la función de retorno usa para seleccionar la plantilla. El viaje espontáneo por la grieta queda sin verificar.

## Hat Datapack desde el JAR publicado

El host carga las funciones de Hat Datapack 1.0 desde `mods/` y ejecuta sus etiquetas `load` y `tick`. El [parche de comandos de inventario](experiments/java-entity-item-commands.patch) incorpora la copia desde una ranura de entidad y el recuento de objetos en ranuras de entidades con `execute if items` y `execute unless items`. La copia conserva la cantidad y los componentes. El host reutiliza el inventario y la sincronización del motor para actualizar al jugador. [JAR publicado y SHA-256](../../worldgen-artifacts.lock)

Un cliente Fabric 26.3 ejecutó `/trigger hat` en Fabric y Pumpkin. Los siete diamantes de la mano aparecieron en la cabeza con el nombre `Test Hat`. Con la cabeza ocupada, el mismo comando mostró el mensaje del JAR y conservó tres esmeraldas en la mano. Después de reiniciar, el cliente recuperó ambas pilas y pudo ponerse las esmeraldas al liberar la ranura. El JAR se descubrió en Pumpkin aunque se renombró a `renamed.jar`. SimpleJoinMessages coexistió con el datapack y reutilizó su módulo nativo en el reinicio con `PATH` vacío y sin JVM.

El recuento admite nombres o rangos de ranuras y predicados por ítem, etiqueta o comodín. Cada copia toma una ranura de una entidad como origen. Quedan los selectores compuestos de ranuras y los inventarios de bloques.

## Predicados de componentes en comandos de inventario

El [parche del host](experiments/java-item-component-predicates.patch) evalúa presencia, negación, igualdad mediante los códecs de Pumpkin y coincidencia parcial de `custom_data`. Una coma exige ambos grupos y `|` admite cualquiera de las alternativas. El acceso consulta los componentes efectivos de la pila, incluidas las ausencias explícitas y los valores por defecto. La comparación parcial recorre el NBT por referencia y considera vacío el `custom_data` ausente.

La prueba tomó el predicado del casco de The Ruined Dimension 1 y el nombre `Hover Boots` de The Dreaming Realm 1.4.1 directamente de las funciones de sus JAR. Se ejecutaron como comandos en Fabric 26.3 y Pumpkin, con objetos equipados en un cliente Fabric. También se comprobaron NBT anidado, nombres y datos distintos, presencia, ausencia, combinaciones y el recuento de tres objetos en `armor.*`. Tras reiniciar, ambos servidores repitieron el resultado con el inventario guardado. Pumpkin ejecutó Hat Datapack y SimpleJoinMessages en esa instancia y reutilizó el módulo del plugin sin JVM. [The Ruined Dimension](https://modrinth.com/datapack/the-ruined-dimension/version/XLA1ojTA) · [The Dreaming Realm](https://modrinth.com/datapack/the-dreaming-realm/version/E84jRMEZ)

La prueba usa solo los predicados de los dos JAR de dimensiones. Siguen pendientes sus demás recursos. La igualdad de nombres cubre el texto que representa el códec actual de Pumpkin. Quedan los nombres con formato y otros subpredicados `~`.

## Marcadores de estadísticas de JARs Fabric

El host actualiza los objetivos con criterio `minecraft.custom` cuando Pumpkin incrementa una estadística del jugador. Los objetivos se indexan por ID de estadística y se actualizan junto a los demás marcadores. El selector `scores` consulta el valor del jugador por objetivo y exige que existan todas las puntuaciones de la consulta, aunque el rango incluya cero. [Parche del host aislado](experiments/fabric-custom-stat-scoreboard.patch)

Se cargó el JAR publicado de Join Play Time 1.0 en Fabric 26.3 con Loader 0.20.1 y Fabric API 0.166.2+26.3, y en Pumpkin. Con un cliente real, se fijó `jpt.playTime` en 1199 y el siguiente incremento activó la función original del JAR. `jpt.minutes` pasó de 0 a 1 y el contador de ticks se reinició. Al desconectarse el jugador, `jpt.leave` subió a 1. La instancia nativa también cargó Amplified Nether y SimpleJoinMessages sin JVM. [JAR publicado y SHA-256](../../worldgen-artifacts.lock)

### Persistencia de marcadores compartidos

El host carga `world/data/minecraft/scoreboard.dat` antes de las funciones del datapack. Guarda los objetivos, puntuaciones, ranuras de visualización y equipos de Minecraft 26.3, incluidos sus formatos y metadatos. El guardado periódico en el Overworld, `/save-all` y el cierre publican la instantánea mediante escritura atómica. Un archivo vacío de un guardado anterior se abre con un marcador inicial vacío. El host rechaza un archivo ilegible o con datos de una versión incompatible antes de abrir el mundo. [Parche del host aislado](experiments/fabric-scoreboard-persistence.patch)

Pumpkin guardó el minuto acumulado y la puntuación de desconexión de Join Play Time. El mismo cliente volvió a entrar después de reiniciar con `PATH` vacío. El JAR eliminó la puntuación de desconexión y conservó el minuto. El servidor reutilizó el módulo Bukkit sin JVM.

Un marcador creado en Fabric 26.3 se abrió en Pumpkin, donde un comando ejecutado en el End cambió un valor de −29 a −27. Se verificaron el autoguardado, el reintento tras un fallo de escritura de `/save-all` y el rechazo de un archivo ilegible. Fabric volvió a abrir el marcador de Pumpkin, leyó −27 y encontró el equipo guardado. Una comparación NBT verificó los formatos de número, los colores, el nombre del titular, el objetivo de la barra lateral, el estado de un objetivo `trigger`, el texto alternativo de una traducción y un componente `score`. El formato de disco conserva `display_auto_update`, las reglas de visibilidad y los componentes que dependen del contexto. El comportamiento de `display_auto_update` queda pendiente.

### Puntuaciones en títulos y mensajes

`/title` y `/tellraw` resuelven los componentes `score` usando el origen del comando para los selectores y el destinatario para `*`. Una puntuación ausente aporta texto vacío. Se respeta el formato del titular y, en su ausencia, el del objetivo. [Parche del host aislado](experiments/fabric-score-components.patch)

Un cliente Fabric 26.3 registró los paquetes de título y subtítulo al volver a entrar tras reiniciar. Con el mismo JAR publicado de Join Play Time, Fabric y Pumpkin enviaron `Welcome back!` y `0d 0h 1m`. En una prueba adicional con un comando originado en el End, ambos enviaron `Scores -7/3/end` al leer un titular literal, el destinatario y una puntuación ausente. Con SNBT, el estilo explícito del título prevaleció sobre el formato fijo guardado, el sufijo heredó el color y `/tellraw` resolvió el nombre del jugador en minúsculas. Pumpkin reabrió el mundo con la caché nativa de SimpleJoinMessages, `PATH` vacío y sin JVM en el servidor.

### Cambios de hora y de día en Join Play Time

La prueba prepara el marcador a un tick del minuto, a un minuto de la hora y a una hora del día, según el paso. El cliente permanece conectado y el JAR original procesa cada cambio. Los dos servidores pasaron por `0d 0h 1m`, `0d 1h 0m` y `1d 0h 0m`. Al volver a entrar tras reiniciar, el cliente recibió `Welcome back!` y `1d 0h 0m`. El día quedó guardado y el JAR consumió la puntuación de desconexión. En Pumpkin también se cargaron Amplified Nether y SimpleJoinMessages. El reinicio reutilizó el ELF del plugin con `PATH` vacío y sin JVM. [Prueba reproducible](../../benchmarks/join_play_time.py)

Para repetirla, compila `TitleProbe.java` con Java 25. Incluye en el classpath el cliente Minecraft 26.3, Brigadier 1.3.11 y el JAR de Sponge Mixin del perfil Fabric Loader 0.20.1. Usa `javac -proc:none --release 25` y empaqueta la clase con los dos archivos JSON del directorio de la sonda. El ejecutable indicado en `--client-command` recibe el puerto y el nombre de jugador. Debe conectar por `127.0.0.1` con el JAR de la sonda en `mods/` y dejar la salida del cliente en stdout o stderr. Usa un directorio de juego independiente para cada invocación. [Código de la sonda](../../tests/fixtures/join-play-time-client)

```bash
python3 benchmarks/join_play_time.py \
  --java /ruta/a/java25/bin/java \
  --fabric-template /ruta/a/servidor-fabric-26.3 \
  --launcher /ruta/al/lanzador-hybrid \
  --host /ruta/al/host-hybrid \
  --client-command /ruta/al/ejecutable-del-cliente \
  --work .local/join-play-time
```

La plantilla Fabric aporta el lanzador, las bibliotecas y el `eula.txt` de la prueba local. El script crea un directorio nuevo, descarga los JAR fijados y verifica sus SHA-256 antes de abrir la partida.

### Contadores de muertes y bajas desde JARs publicados

Player Death Count 1.0.1 registra un objetivo `deathCount`, lo coloca en la lista de jugadores y pide un formato rojo. Pumpkin suma una muerte a todos los objetivos de ese criterio durante la transición al estado muerto. `scoreboard objectives setdisplay` asigna o limpia una ranura. `scoreboard objectives modify … numberformat` cambia el formato predeterminado y comparte el codificador de formatos de número para los paquetes de objetivos y puntuaciones. La prueba de persistencia conserva la puntuación, el formato y la ranura, y comprueba que un objetivo `dummy` con valor cero se conserva. [Parche del host aislado](experiments/fabric-player-death-scoreboard.patch)

Se copiaron los JAR originales de Player Death Count 1.0.1 y Mob Kill Counter 1.0.0 a la misma instancia con nombres arbitrarios. Un cliente Fabric 26.3 recibió `Mob Kills: 0` y luego `Mob Kills: 1` tras una baja de cerdo atribuida al jugador. La muerte posterior del jugador incrementó el objetivo de la lista a 1, con formato rojo, y dejó el contador de bajas en 1. Fabric y Pumpkin entregaron los mismos valores y el mismo formato al reabrir la partida. En Pumpkin coexistió SimpleJoinMessages y se reutilizó su módulo nativo con `PATH` vacío. Se verificó la ausencia de JVM en ambos procesos Pumpkin. [JARs publicados y SHA-256](../../worldgen-artifacts.lock)

### Coords & Days desde el JAR publicado

El inventario y el host leen `fabric.mod.json` con o sin la marca UTF-8 inicial. Los comandos de texto resuelven `nbt` con una fuente `storage` usando el mismo analizador de rutas que `/data`. Con `interpret: true` decodifican el valor NBT como un componente de texto. Esta ruta se comparte entre `/title` y `/tellraw`, con un límite de 65.536 consultas de almacenamiento por destinatario durante la resolución. [Parche del host aislado](experiments/fabric-storage-components.patch)

Se cargó Coords & Days 1.1.0+26.X desde su JAR publicado. Con el tiempo fijado en 72019 ticks y el cliente en `(-12.4, 80, 36.9)`, Fabric 26.3 y Pumpkin enviaron `Block: -13 80 36` y `Day #3` en la barra de acción, con los mismos siete caracteres de espaciado. Coincidieron al arrancar y después de reabrir el mundo. Pumpkin cargó SimpleJoinMessages y reutilizó su módulo nativo con `PATH` vacío y sin JVM. Se comparó el contenido de los paquetes del cliente. Queda verificar la visualización con los shaders del JAR. [JAR publicado y SHA-256](../../worldgen-artifacts.lock)

Una prueba de `/tellraw` comparó el texto recibido con dos cadenas de una lista y un separador dado por el comando. Coincidieron las salidas de los modos rico, plano e interpretado. La comparación se limitó a texto plano. Quedan la paridad de estilos y de formato de NBT complejo, el comportamiento ante rutas inválidas o almacenamiento ausente y las fuentes de entidades y bloques.

## Generación automática de portales de retorno

El host aislado incorpora `execute store result score` y `execute store success score` a partir de la propuesta de Pumpkin #3987. En Fabric 26.3 y Pumpkin se verificaron el resultado negativo, el cero exitoso, el fallo, dos destinos encadenados y una condición que omite el comando. Un objetivo creado en el Overworld se pudo leer y actualizar desde el End. Una condición terminal `if loaded` falsa guardó cero en ambos servidores. El marcador del host es común a todas las dimensiones del servidor. [Propuesta de Pumpkin](https://github.com/Pumpkin-MC/Pumpkin/pull/3987) · [Parche de comandos](experiments/fabric-execute-store-score.patch) · [Parche del marcador compartido](experiments/fabric-shared-scoreboard.patch)

El tick del JAR publicado de Nullscape 2.0.1 eligió y colocó por sí mismo una plantilla de retorno con semilla `881`. La prueba preparó el destino cargado `(2584, 233, 775)`, configuró su enlace de vuelta y escribió ese destino en el portal de origen `(2573, 230, 764)`. Los guardados Anvil contienen tres portales de retorno, incluido el bloque preparado, y los tres apuntan al origen en ambos servidores. Pumpkin sacó 5 y Fabric sacó 6, dos orientaciones de `return_shadow2_small`. Pumpkin arrancó con `PATH` vacío, un cliente Fabric y FreshGreeting reutilizado desde caché. Los mapas de memoria del servidor mostraron el módulo nativo de FreshGreeting y ninguna JVM. Al reabrir ese guardado, se colocaron los pies del jugador dentro de cada portal mediante un comando. Con la dimensión fijada explícitamente en el End, el motor trasladó al jugador desde el portal de origen hasta `(2583.5, 277, 774.5)` y desde el portal de retorno hasta `(2570.5, 255, 767.5)`.

## Primer cruce con un destino descargado

Un cliente Fabric entró en el portal original de Nullscape `(2584, 275, 773)` en dos partidas de semilla `881`. Antes de entrar, la consulta de NBT confirmó que el portal carecía de `exit_portal` en ambos servidores. Fabric 26.3 escribió `(1144, 69, 335)` y guardó allí un bloque de portal cuyo enlace apuntaba al origen. Pumpkin escribió `(1226, 85, 367)` y trasladó al jugador mientras ese chunk seguía descargado. El bloque esperado siguió siendo aire después de cargar el chunk con un segundo cliente. Los dos resultados se comprobaron en Anvil. En este ensayo el servidor Pumpkin reutilizó FreshGreeting desde caché y ejecutó el JAR de Nullscape sin JVM.

En otro ensayo en Pumpkin, `forceload add` marcó un chunk del End y `forceload query` confirmó la marca. `execute if loaded` siguió fallando durante diez segundos sin jugadores en la zona. El comando actualiza los chunks activos de simulación, pero no añade un ticket al cargador. Minecraft 26.3 solicita el chunk en `ServerLevel.setChunkForced` al crear la marca. La búsqueda del gateway de Pumpkin también interpreta una lectura de un chunk descargado como terreno vacío. El ensayo identificó la necesidad de cargar el terreno antes de elegir y escribir el destino. [Corrección y prueba posterior](AOT.md#primer-cruce-completo-desde-una-grieta-sin-enlazar)

## Primer cruce completo desde una grieta sin enlazar

Un cliente Fabric entró en el portal de la grieta generada por Nullscape 2.0.1 en `(2573, 230, 764)`, con semilla `881` y sin `exit_portal`. Los chunks del destino se solicitaron al cargador de Pumpkin y el jugador cruzó en cuanto terminó la preparación. El servidor solo escribió el enlace del origen después de colocar el portal de retorno. El tick original del JAR propagó el destino a los diez bloques de origen, retiró sus marcadores y colocó una de sus plantillas de retorno. El cliente cruzó de vuelta. Para activar las colisiones, la prueba puso los pies del jugador dentro de cada portal mediante un comando. Los mapas del proceso Pumpkin mostraron el ELF de FreshGreeting reutilizado y ninguna JVM. [Parche del host aislado](experiments/fabric-end-gateway-chunk-loading.patch)

Fabric 26.3 eligió el destino `(1144, 69, 335)` y Pumpkin eligió `(1144, 69, 328)`. Se verificaron el bloque y el NBT de cada portal en Anvil. En una tirada de Pumpkin se guardaron tres retornos, incluido el portal central, y en Fabric se guardaron cinco. Ambos conjuntos apuntaban al origen. Las tiradas eligieron variantes distintas. Al reabrir el mundo de Pumpkin con la caché nativa se recuperaron el enlace y el cruce. En otra ejecución se cambió la altura del jugador con un segundo teletransporte mientras se cargaba el destino. La primera solicitud se canceló y el portal original quedó sin enlace.

Se repitió la ida y vuelta en un mismo servidor con los JAR originales de Clumps, Farmer’s Delight Refabricated y Tech Reborn junto a Nullscape y FreshGreeting. El host se inició con `PATH` vacío, reutilizó seis módulos nativos y los mapas del proceso confirmaron la ausencia de JVM.

La búsqueda usa los tickets del cargador de chunks y completa las escrituras en la fase serial del mundo. Los tickets de llegada duran 40 ticks del mundo, de modo que siguen disponibles durante el siguiente tick de datapacks y durante el procesamiento de los paquetes de llegada. El ensayo cubre este recorrido en el End. La paridad de coordenadas sigue pendiente. [Carga de terreno mediante `forceload`](AOT.md#carga-de-terreno-con-forceload)

## Carga de terreno con forceload

`/forceload add` solicita al cargador el chunk marcado y su entorno de dos chunks. La carga de terreno se realiza en el sistema de chunks, sin detener el tick mientras se genera. `execute if loaded` indica cuándo se puede operar sobre el chunk. Los comandos y Wasm comparten las marcas por dimensión. Los GameTests conservan sus propios tickets temporales. [Parche del host aislado](experiments/fabric-forceload-tickets.patch)

Con el JAR publicado de Nullscape 2.0.1 y FreshGreeting en caché, Pumpkin 26.3 cargó dos chunks del End sin jugadores conectados. Se comparó con Fabric Loader 0.20.1 y Fabric API 0.166.2+26.3. En ambos servidores, añadir un rango con un chunk ya marcado devolvió un cambio. Repetir el mismo rango falló, la consulta devolvió dos marcas y un rango superior al límite de 256 se rechazó. Se colocó un bloque de oro sin conectar un cliente. El host nativo se ejecutó con `PATH` vacío y los mapas del proceso mostraron el módulo FreshGreeting sin JVM.

El formato gzip NBT es el de Minecraft 26.3, en `dimensions/<espacio>/<dimensión>/data/minecraft/chunk_tickets.dat`. La escritura atómica conserva entradas de otros tipos. Un archivo ilegible se deja intacto y se rechazan las operaciones que requieren editarlo. Cuando falla una escritura, `/save-all` informa del error y se puede reintentar. Tras reiniciar, ambos servidores recuperaron las marcas y el bloque de oro, y retiraron las marcas mediante `remove` y `remove all`. Un segundo reinicio confirmó que las marcas retiradas no reaparecían. Pumpkin leyó las marcas escritas por Fabric y Fabric leyó las escritas por Pumpkin. Al provocar un fallo de escritura en el archivo temporal, Pumpkin informó del error y guardó la marca al repetir `/save-all`.

En esa revisión, Fabric recuperó los marcadores guardados de la grieta de Nullscape al forzar su chunk. Pumpkin cargó el terreno y los marcadores siguieron ausentes. [Corrección y ensayo posterior](AOT.md#entidades-guardadas-en-chunks-forzados)

## Entidades guardadas en chunks forzados

Con semilla `881`, se forzó el chunk `[160, 47]` del End sin jugadores conectados. Pumpkin y Fabric 26.3 recuperaron los diez marcadores de la grieta de Nullscape 2.0.1. Los dos servidores recuperaron una etiqueta nueva tras reiniciar. En Pumpkin también retiramos la marca, esperamos a que los marcadores salieran de la simulación y volvimos a marcar el chunk. La comparación de Anvil confirmó que sobrevivieron los diez UUID originales con sus etiquetas y sin duplicados. En una prueba con cliente, los diez marcadores siguieron activos después de que el último jugador se desconectara. [Parche del host aislado](experiments/fabric-forced-chunk-entities.patch)

En otra copia de cada mundo se forzaron los chunks del origen y del destino. Se preparó un portal en `(2584, 233, 775)` y se escribió ese destino en el portal de origen. Con cero jugadores, el tick del JAR original enlazó los diez portales de la grieta, retiró sus marcadores y eligió una plantilla de retorno. Se comprobaron seis portales de vuelta guardados en Pumpkin y tres en Fabric, con dos tiradas distintas. Pumpkin arrancó con `PATH` vacío, FreshGreeting en caché y sin JVM en el proceso.

También se repitió la ida y vuelta con los JAR de Clumps, Farmer’s Delight Refabricated y Tech Reborn junto a Nullscape y FreshGreeting. El host cargó seis módulos nativos desde caché. En esa prueba mantuvimos forzado el chunk de origen después de que llegara el cliente para consultar el enlace tras el cruce. En la ejecución anterior el origen se descargó antes de la consulta, y Anvil confirmó que el enlace y los seis portales de retorno se habían guardado.

El servidor lee las entidades en lotes de hasta 32 chunks por dimensión y activa los resultados al comienzo de la simulación del mundo. Un guardado fallido retiene una copia de los registros pendientes, que puede reintentarse aunque se vuelva a activar el chunk. Queda medir la latencia y la memoria con grandes conjuntos de marcas. [Prueba de acceso dentro de una función](#forceload-y-escritura-en-la-misma-función)


## Forceload y escritura en la misma función

Comparamos dos mundos nuevos con semilla `881`, cero jugadores y el JAR publicado de Nullscape 2.0.1. La referencia usó Minecraft Java 26.3, Fabric Loader 0.20.1 y Fabric API 0.166.2+26.3. El host de Pumpkin correspondía a `fbf8a1384` de `feature/compat-runtime`. Arrancó con `PATH` vacío y reutilizó el módulo nativo de FreshGreeting. Los mapas del proceso confirmaron la presencia del ELF y la ausencia de `libjvm` y `libjli`.

El JAR de prueba usa el formato de datos 121 y contiene `data/flow/function/cold.mcfunction` con este cuerpo:

```mcfunction
data modify storage flow:trace steps append value "cold-before"
execute in minecraft:the_end run forceload add 4041 -583
execute in minecraft:the_end run setblock 4041 242 -583 minecraft:gold_block
data modify storage flow:trace steps append value "cold-after"
```

Antes de llamar a `function flow:cold`, se inicializa la traza con `data modify storage flow:trace steps set value []` y se confirma que `execute in minecraft:the_end if loaded 4041 242 -583` falla. En ambos servidores, la traza contiene `cold-before` y `cold-after` en ese orden. Al consultar el bloque tras la función, Fabric ya tiene el bloque de oro. En Pumpkin, `setblock` devuelve un error de posición descargada y el bloque sigue ausente cuando el chunk termina de cargar. Al repetir la escritura después de que `execute if loaded` tenga éxito, Pumpkin coloca el bloque. Ambos servidores recuperan sus respectivos bloques tras reiniciar.

En Java 26.3, `ServerLevel.setChunkForced` llama a `getChunk` cuando añade una marca nueva. En Pumpkin, la marca envía la solicitud al cargador y devuelve el control al ejecutor de funciones antes de que llegue el terreno. En esa versión, el ejecutor devolvía el control antes de que el terreno estuviera disponible.

La prueba actual cubre una llamada por consola y otra iniciada por `schedule function`, cada una sobre un chunk del End inicialmente descargado. La función interna fuerza la carga, coloca oro y devuelve −7. Su llamadora guarda ese resultado con `execute store` y devuelve 29. Fabric 26.3 y Pumpkin Hybrid coincidieron en los dos valores, el orden de las tres marcas y la colocación en los dos casos. Ambos recuperaron los bloques después de reiniciar. Mientras esperaba el terreno, Pumpkin atendió consultas de la consola y mantuvo en 113 la puntuación que debía escribir la función llamadora. El host nativo cargó el JAR original de Nullscape y reutilizó FreshGreeting desde la caché con `PATH` vacío y sin JVM. El JAR de prueba tiene SHA-256 `26dae6fd9b4eadc292cd329e06e2bb7501c1b681cc68ebe7a6ea963bc9c65a56`. Se reproduce con `--forceload` en el comparador de funciones y un directorio nuevo en `--work`. [Comparador](../../benchmarks/function_returns.py)

Fabric puede colocar el bloque cuando `execute if loaded` aún falla. En Java 26.3, ese predicado exige un chunk en estado `ENTITY_TICKING` y sus entidades cargadas. `setblock` exige acceso al terreno. La reanudación de comandos que escriben bloques debe tomar como referencia la disponibilidad del terreno.

El cuerpo preparado conserva las líneas, las macros y la posición de ejecución. Cuando `forceload add` marca chunks nuevos con terreno pendiente, el ejecutor conserva también el contexto, la llamada anidada y los consumidores de resultado. El hilo de generación sigue a cargo del terreno. La cola del servidor consulta los comandos suspendidos al comienzo del tick y publica el resultado una vez que llega el terreno. Los comandos que llegan por consola o por chat y el ciclo de funciones de datapack usan esta ruta. Los bloques de comandos también usan esta cola. [Prueba de la cadena](#reanudación-de-bloques-de-comandos) Quedan las mediciones de carga sostenida. [Cuerpo preparado](experiments/fabric-function-cursor.patch) · [Parche de reanudación del host aislado](experiments/fabric-function-chunk-wait.patch)


### Chunks disponibles para ejecutar comandos

`execute if loaded` y `unless loaded` consultan el chunk de la posición. El predicado requiere terreno disponible, un chunk activo y entidades incorporadas a la simulación. La altura del argumento no cambia la consulta. Las operaciones que escriben bloques siguen consultando la disponibilidad de su terreno. [Parche del host aislado](experiments/fabric-execute-loaded.patch)

En un servidor vacío con Nullscape 2.0.1, Fabric y Pumpkin permitieron escribir un bloque de esmeralda en el chunk vecino del que estaba forzado. Los dos devolvieron falso para `if loaded` en ese vecino y verdadero para `unless loaded`. En el chunk marcado devolvieron verdadero tanto a la altura del bloque como en Y=4096. La función original `nullscape:link_rift/place_other_side`, ejecutada en el vecino, guardó cero en `#loaded nullscape.temp` en ambos servidores. La prueba usa el JAR de datos y el plugin FreshGreeting fijados para las pruebas anteriores, con el plugin en caché y sin JVM en Pumpkin. Queda comparar el borde de simulación con jugadores y durante cambios de dimensión. [Comparador con `--forceload`](../../benchmarks/function_returns.py)


### Reanudación de bloques de comandos

Una cadena conserva el punto de ejecución cuando uno de sus comandos espera terreno. El resultado del comando en curso actualiza `SuccessCount` antes de que el siguiente bloque condicional lo consulte. Un bloque repetidor mantiene una sola ejecución activa. Si el bloque que espera se rompe, se sustituye o su chunk se descarga, se descarta su continuación al volver a consultar la cola. [Parche del host aislado](experiments/fabric-command-block-resume.patch)

La prueba accionó con redstone un bloque de impulso y dos bloques de cadena condicionales en el Overworld. Los dos primeros ejecutaron funciones anidadas, cada una sobre un chunk del End que aún no estaba cargado. Fabric 26.3 y Pumpkin Hybrid colocaron ambos bloques de oro, guardaron 29 en los dos marcadores y ejecutaron el último bloque una sola vez. Los tres `SuccessCount` quedaron en 1. Se verificó la traza de las dos llamadas y que los cuatro bloques del ensayo, incluidos los escenarios de consola y programación, reaparecieron tras reiniciar. El JAR de prueba tiene SHA-256 `3f5d62913b3e63c3cd01f755f12d77f14a2a4d7318f6dc7d735bd9786f9e6f85`. El modo `--forceload` usa Nullscape 2.0.1 y FreshGreeting desde la caché nativa sin JVM. [Comparador](../../benchmarks/function_returns.py)


### Reanudación de vagonetas de comandos

La activación desde un carril usa la misma cola de comandos. La vagoneta conserva el origen y el contexto de la llamada mientras llega el terreno. Al terminar, recibe su `SuccessCount` y actualiza `LastOutput` si el seguimiento de salida está activo. Si se edita el comando, se retira la vagoneta o cambia de dimensión mientras espera, se cancela la continuación. La prueba de Rust cubre la cancelación por edición. [Parche del host aislado](experiments/fabric-command-minecart-resume.patch)

Se activó una vagoneta en el Overworld con un carril que el propio comando desactiva. La función anidada solicitó un chunk frío del End y colocó oro. Fabric 26.3 y Pumpkin Hybrid coincidieron en los retornos de −7 y 29, el orden de los comandos, `SuccessCount=1` y la presencia de `LastOutput`. Al reiniciar se recuperaron el oro, la vagoneta y `LastOutput`. Ambos servidores restablecieron `SuccessCount` a 0 al publicar el comando guardado en el rastreador de la entidad. El servidor nativo cargó Nullscape 2.0.1 y FreshGreeting en caché, sin JVM. El JAR de prueba ampliado tiene SHA-256 `d371843e16f3430d98cd00b8c0da48e547f8cd1a7e9a8fc483aff914d45a39b3`. [Comparador con `--forceload`](../../benchmarks/function_returns.py)

## Cadencia de los bloques repetidores

Con cuatro repetidores automáticos, Fabric 26.3 ejecutó una función con macro y `return run` 104 veces por bloque en 104 ticks. El host Pumpkin anterior solo la ejecutó 52 veces por bloque. Al despachar la llamada, el planificador del chunk ya ha avanzado a la ranura del próximo tick. El repetidor usa esa ranura para volver a programarse y el host corregido alcanzó las 104 ejecuciones por bloque. [Parche del host aislado](experiments/fabric-command-block-cadence.patch)

Dos repetidores adicionales pidieron chunks distintos del End inicialmente descargados. Cada función comenzó y terminó una vez, dejó oro en su destino y retiró el repetidor que la inició. Pumpkin respondió a consultas de puntuación mientras ambas funciones esperaban el terreno. La instancia usó Nullscape 2.0.1 y FreshGreeting en caché nativa con `PATH` vacío y sin JVM. [Comparador y medición](PERFORMANCE.md#bloques-repetidores-y-cargas-simultáneas-en-el-end)

En tres rondas con el binario optimizado, los 64 repetidores conservaron la cadencia de una llamada por tick, con 10.496 llamadas por ronda tanto en Pumpkin como en Fabric. El control con los 64 repetidores inactivos completó cero llamadas. [Resultados](PERFORMANCE.md#bloques-repetidores-y-cargas-simultáneas-en-el-end)

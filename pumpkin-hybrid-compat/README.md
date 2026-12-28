# Pumpkin Hybrid Compat

Workspace independiente de Pumpkin Hybrid. Su objetivo es compilar los JAR originales de mods y plugins a módulos nativos que ejecute Pumpkin sin JVM. El perfil de Minecraft Java 26.3 ya arranca cuatro mods Fabric y dos plugins Bukkit en el mismo servidor y reabre el mundo con los once módulos en caché. [Matriz de compatibilidad](docs/hybrid/COMPATIBILITY.md) · [Evidencia AOT](docs/hybrid/AOT.md) · [Seguir el desarrollo](docs/hybrid/CONTINUAR.md)

## Paquete Linux

Desde este workspace, `bash tools/build-content-host.sh .local/build-paquete --bundle` construye los dos binarios de la revisión Git actual y devuelve la ruta a `pumpkin-hybrid-linux-<arquitectura>.tar.gz`. La compilación requiere Rust 1.100.0, un compilador C y las herramientas habituales de Linux. En el equipo de juego basta con extraer el paquete y seguir la guía incluida. Usa un equipo Linux con la arquitectura y las bibliotecas de sistema compatibles con las de compilación. [Guía del paquete](docs/hybrid/BUNDLE.md)

## Ensayo nativo con tres mods y un plugin

En Linux, con Rust 1.100.0, `curl` para descargar los JAR y `cc` para el primer enlace, ejecuta desde este workspace:

```bash
cargo +1.100.0 build --locked -p pumpkin-hybrid-compat
content_host=$(bash tools/build-content-host.sh .local/content-host)
./target/debug/pumpkin-hybrid-compat prepare-content-aot .local/content-instance
./target/debug/pumpkin-hybrid-compat check-content-aot .local/content-instance
./target/debug/pumpkin-hybrid-compat prepare-content-client .local/content-client --instance .local/content-instance
./target/debug/pumpkin-hybrid-compat run-content-aot .local/content-instance "$content_host" 25593
```

El lanzador descarga y comprueba los JAR de Clumps, Farmer’s Delight Refabricated, Tech Reborn y HNoJoinMessage. En el launcher de Minecraft, usa `.local/content-client` como directorio de juego de un perfil Minecraft 26.3 con Fabric Loader 0.20.1. `prepare-content-client --instance` copia los tres JAR desde el servidor e instala Fabric API 0.166.2+26.3. Si esa versión de Fabric API ya está en `mods/` de la instancia, también la copia. El lanzador vuelve a verificar cada copia antes de instalarla. Usa un directorio dedicado al perfil para evitar mezclar mods. El host escucha en `127.0.0.1:25593`.

Construye el lanzador y el host a partir de la misma revisión al actualizar. Antes de abrir el mundo, `run-content-aot` consulta la versión del contrato del host y el protocolo Java en un directorio temporal. El diagnóstico indica cómo reconstruir el host si encuentra un binario incompatible.

El servidor crea un mundo Anvil en el directorio que indica `default_level_name` en `pumpkin.toml` (`world` por defecto). Usa un directorio nuevo para el primer arranque. Los siguientes arranques reabren ese mundo con el mismo comando. El servidor guarda con `stop`, Ctrl+C o SIGTERM. El escenario con máquinas precargadas sigue disponible con `--demo`. Para reabrir un mundo de demostración existente, usa `--reload`. [Acciones verificadas y alcance](docs/hybrid/AOT.md#tres-mods-fabric-y-un-plugin-bukkit-en-pumpkin)

Para alojar una partida con cuentas de Minecraft Java, añade `--listen <IP>` al comando de arranque. Usa la IPv4 o IPv6 de la interfaz elegida y mantén el puerto en su argumento habitual. Este modo habilita el cifrado y valida la sesión con el servicio de autenticación de Pumpkin, que usa Mojang por defecto. Si cambias una partida local a este modo, las cuentas autenticadas se reconocerán por sus propios UUID. Los inventarios, permisos y hogares previos siguen asociados a los UUID locales. [Arranque de un mundo de juego](docs/hybrid/AOT.md#arranque-de-un-mundo-de-juego)

También puedes colocar los tres JAR originales en `mods/` y un plugin Bukkit de anuncios en `plugins/`. El lanzador identifica los mods de la demostración y CommandBlocker por SHA-256. Para el plugin de anuncios, lee `plugin.yml` y comprueba que puede traducir su bytecode. También descubre mods declarativos de generación compatibles por su contenido. `check-content-aot` muestra los archivos elegidos y las dependencias Fabric antes de iniciar el servidor.

Para empezar una partida con una selección propia, crea un directorio de instancia y copia solo los JAR admitidos que quieras activar. El arranque normal carga esa selección. `prepare-content-aot` sigue instalando el conjunto de demostración. `prepare-content-client .local/cliente-propio --instance .local/instancia-propia` prepara Fabric API y los mods de contenido seleccionados. Puedes reutilizar el directorio si sus mods pertenecen a esa selección. Si hay un JAR sobrante, el comando indica su ruta antes de instalar archivos. El servidor registra los mods que dejan bloques, ítems u orbes en el mundo. Puedes añadirlos al reiniciar. Para volver a abrir un mundo que ya los utilizó, conserva sus JAR.

`run-content-aot` abre los JAR admitidos, comprueba su SHA-256 dentro del proceso, prepara automáticamente sus módulos nativos antes de cargar el mundo y reutiliza los ELF validados de `.aot-cache/`. La recarga con caché completa funciona con `PATH` vacío. La cobertura depende de los contratos documentados para cada extensión de Minecraft 26.3. [Alcance del perfil](docs/hybrid/ROADMAP.md#3-compatibilidad-incremental)

`check-fabric-dependencies <instancia>` muestra qué versiones selecciona el resolvedor de Fabric 26.3 para los JAR en `mods/`, incluido el origen de cada biblioteca anidada. Para verificar si el runtime nativo puede usar los JAR de la instancia, ejecuta `check-content-aot <instancia>`. [Selección de versiones](docs/hybrid/AOT.md#dependencias-fabric-con-versiones-alternativas)

Coloca en `plugins/` los JAR Bukkit de anuncios que quieras activar. El lanzador comprueba sus nombres y bytecode, y ejecuta los callbacks admitidos por prioridad Bukkit. Puedes seleccionar un único JAR de anuncios con `--bukkit plugins/NoJoinLeaveMessages.jar`. CommandBlocker se detecta por separado. [Plugins probados y alcance](docs/hybrid/AOT.md#varios-plugins-bukkit-en-una-instancia-fabric)

Para añadir CommandBlocker 1.7.2 al mismo perfil, ejecuta `prepare-content-aot .local/content-instance --command-blocker`. El lanzador detecta el JAR al arrancar, también si lo has renombrado. Edita `plugins/CommandBlocker/config.yml` para configurar las reglas. La configuración de demostración bloquea `/msg`, `/tell` y `/w` para jugadores sin permiso de excepción. [Prueba con ambos plugins](docs/hybrid/AOT.md#commandblocker-junto-a-los-tres-mods-fabric)

Añade `--teleport-commands` a `prepare-content-aot` para instalar Teleport Commands 1.3.5. `run-content-aot` activa automáticamente su JAR original en `mods/`, incluso si tiene otro nombre. El perfil admite `/worldspawn`, `/sethome` y `/home`. Puedes añadir `/worldspawn` y `/sethome` a la lista de CommandBlocker para limitar esos comandos a operadores. [Prueba con los cuatro mods y ambos plugins](docs/hybrid/AOT.md#teleport-commands-y-commandblocker-en-el-perfil-de-contenido)

## Avisos personalizados con SimpleJoinMessages

Coloca el JAR original SimpleJoinMessages 1.0 en `plugins/`. Si es el único plugin de anuncios, el lanzador lo detecta aunque hayas renombrado el archivo. Los avisos `[+] nombre` y `[-] nombre` conservan los colores del plugin y funcionan con los perfiles Fabric y NeoForge admitidos. [Prueba de SimpleJoinMessages](docs/hybrid/AOT.md#avisos-personalizados-con-simplejoinmessages)

## Clumps NeoForge con plugins Bukkit

Usa el mismo host de contenido para una instancia nueva en Linux. Esta preparación descarga Clumps NeoForge 26.3.2, HNoJoinMessage y CommandBlocker. El lanzador detecta la edición NeoForge por el JAR original y rechaza mezclarla con JAR de Fabric.

```bash
./target/debug/pumpkin-hybrid-compat prepare-content-aot .local/neoforge-instance --neoforge --command-blocker
./target/debug/pumpkin-hybrid-compat check-content-aot .local/neoforge-instance
./target/debug/pumpkin-hybrid-compat run-content-aot .local/neoforge-instance "$content_host" 25594
```

Conecta un cliente Minecraft Java 26.3 a `127.0.0.1:25594`. Clumps modifica el comportamiento de los orbes en el servidor y este perfil usa el cliente estándar. [Perfil NeoForge y alcance](docs/hybrid/AOT.md#clumps-neoforge-con-plugins-bukkit)

## Random Items Command Forge con plugins Bukkit

En una instancia nueva, usa el mismo host de contenido construido arriba. La preparación descarga Random Items Command 1.1, HNoJoinMessage y CommandBlocker. El lanzador identifica el JAR original de Forge por SHA-256. Cada instancia admite una familia de cargadores de mods.

```bash
./target/debug/pumpkin-hybrid-compat prepare-content-aot .local/forge-instance --forge --command-blocker
./target/debug/pumpkin-hybrid-compat check-content-aot .local/forge-instance
./target/debug/pumpkin-hybrid-compat run-content-aot .local/forge-instance "$content_host" 25595
```

Conecta un cliente Minecraft Java 26.3 a `127.0.0.1:25595`. El mod añade un comando del servidor y el cliente puede conectarse sin instalarlo. Desde la consola del servidor, concede el permiso de operador con `op <jugador>`. En el juego, ejecuta `/getRandomItem 3 1` con esa grafía para recibir tres objetos aleatorios. Para que CommandBlocker filtre el comando, añade `/getRandomItem` a `Commands` con `Mode: BLACKLIST` en `plugins/CommandBlocker/config.yml`. [Perfil Forge y pruebas](docs/hybrid/AOT.md#random-items-command-forge-con-plugins-bukkit)

## Comandos de mods Fabric

Copia a `mods/` un JAR Fabric compatible que registre su comando con `CommandRegistrationCallback`. `check-content-aot` comprueba el descriptor y el bytecode. `run-content-aot` prepara la caché y activa el comando junto con los plugins de la instancia. El perfil admite ramas con hasta 16 argumentos enteros por ruta, permisos de nivel de Minecraft y comandos que consultan, colocan o sustituyen condicionalmente un bloque vanilla en un chunk cargado. Puedes usar el cliente estándar de Minecraft Java 26.3. [Patrón de bytecode y pruebas](docs/hybrid/AOT.md#comandos-fabric-reconocidos-por-bytecode)

Simple Playtime Command 1.1.0 se instala copiando su JAR Fabric 26.3 a `mods/`. El comando `/playtime` está disponible para los jugadores desde el arranque y lee su tiempo de juego guardado. [JAR publicado](https://modrinth.com/mod/simple-playtime-command/version/PxrVrsA8) · [Prueba comparativa](docs/hybrid/AOT.md#simple-playtime-command-desde-el-jar-publicado)

## Cambios en la generación del mundo

Para usar Nullscape 2.0.1 en Minecraft 26.3, copia el JAR Fabric publicado a `mods/` de una instancia nueva, comprueba la selección con `check-content-aot` y arranca con `run-content-aot`. El End genera su terreno, biomas y estructuras. Desde el End puedes usar `/locate structure nullscape:crashed_ship`, `nullscape:dragon_skeleton` o `nullscape:rift`. Conserva el JAR para volver a abrir el mundo. Se verificó la ida y vuelta desde una grieta sin enlazar cuando el destino aún estaba descargado. [Resultados y alcance](docs/hybrid/AOT.md#primer-cruce-completo-desde-una-grieta-sin-enlazar)

Copia el JAR Fabric publicado de No Surface Lava 1.2 a `mods/` y arranca la instancia con `run-content-aot`. El servidor lee los reemplazos de generación del JAR y omite los lagos superficiales y los manantiales de lava afectados en los chunks nuevos del Overworld. Puedes conectarte con el cliente estándar de Minecraft Java 26.3. [JAR publicado](https://modrinth.com/datapack/nosurfacelava/version/rqqF4EvV) · [Prueba y alcance](docs/hybrid/AOT.md#reemplazo-de-generación-vanilla-desde-jars-fabric)

Flat Bedrock 26.3.0.1 se instala copiando su JAR Fabric a `mods/`. El mismo lanzador aplica sus reglas de roca madre a los chunks nuevos del Overworld y del Nether. [JAR publicado](https://modrinth.com/mod/flat-bedrock/version/YpOl2dCl) · [Prueba y alcance](docs/hybrid/AOT.md#flat-bedrock-en-el-overworld-y-el-nether)

Cleaner Caves 1.1 se instala del mismo modo. Se verificó junto con Flat Bedrock y el plugin Bukkit FreshGreeting en un servidor nativo. [JAR publicado](https://modrinth.com/datapack/cleaner-caves/version/k6g0Zoxo) · [Prueba combinada](docs/hybrid/AOT.md#cleaner-caves-y-flat-bedrock-juntos)

Para añadir campos de cultivo al Overworld, copia el JAR original de Fields 1.1.0 a `mods/`. Pumpkin lee sus ocho plantillas NBT y las genera en llanuras. Se comprobó junto con Every Mining Dimension, Amplified Nether, Simple Playtime Command y tres plugins Bukkit. [JAR publicado](https://modrinth.com/mod/fields/version/sl8ihvfa) · [Prueba de generación y guardado](docs/hybrid/AOT.md#fields-desde-el-jar-publicado)

Para Amplified Nether 1.3.0, copia el JAR publicado a `mods/` de una instancia Fabric 26.3 y habilita el Nether con `allow_nether = true` en `pumpkin.toml`. `run-content-aot` aplica los ajustes al generar chunks nuevos del Nether. Conserva el JAR y la configuración al reabrir el mundo. La prueba usó FreshGreeting en `plugins/` y un cliente Fabric con el mismo JAR. [JAR publicado](https://modrinth.com/mod/amplified-nether/version/IYaFP7y8) · [Prueba y alcance](docs/hybrid/AOT.md#amplified-nether-desde-el-jar-publicado)

Amplified Nether Height 1.5 amplía los límites de construcción del Nether desde su propio JAR. Copia el archivo a `mods/` de una instancia nueva y arranca con `run-content-aot`. El límite de construcción pasa a Y=383. El generador mantiene su techo de roca madre en Y=127. [JAR publicado](https://modrinth.com/mod/amplified-nether-height/version/xSWjR6bW) · [Prueba comparativa](docs/hybrid/AOT.md#altura-de-dimensiones-vanilla-desde-jars-fabric)

El mismo contrato admite JAR Fabric que cambian la distribución de elementos vanilla en chunks nuevos mediante cadenas de cantidad, dispersión horizontal, rareza, altura y bioma. Comprueba el inventario con `check-content-aot`. [Formato admitido](docs/hybrid/AOT.md#reemplazo-de-generación-vanilla-desde-jars-fabric)

El mismo arranque descubre JAR Fabric de datos con dimensiones de generación plana o basada en ajustes de ruido vanilla. Pueden usar tipos vanilla o personalizados. Si otro JAR declara el tipo, instálalo también en `mods/`. Usa `execute in <namespace:dimensión> run tp <jugador> <x> <y> <z>` desde la consola para acceder a ellas. El cliente estándar recibe el registro de dimensiones del servidor. Para reabrir el mundo, conserva las definiciones de sus dimensiones. [Dimensiones planas](docs/hybrid/AOT.md#dimensiones-planas-desde-jars-fabric) · [Dimensiones por ruido](docs/hybrid/AOT.md#dimensiones-por-ruido-desde-jars-fabric)

Un JAR Fabric de datos puede sustituir el generador del Overworld, Nether o End y declarar el tipo de esa dimensión en el mismo paquete. El tipo conserva su identificador de red. El generador se aplica a los chunks nuevos. Conserva el JAR para reabrir el guardado con la misma configuración. [Generadores vanilla](docs/hybrid/AOT.md#generadores-de-dimensiones-vanilla-desde-jars-fabric) · [Tipos de dimensión](docs/hybrid/AOT.md#tipos-de-dimensión-vanilla-en-jars-fabric)

Para JAR con `overlays`, Pumpkin Hybrid selecciona los recursos de generación del formato de datos de Minecraft 26.3. Si varias capas activas declaran el mismo recurso, prevalece la última en `pack.mcmeta`. [Selección de recursos](docs/hybrid/AOT.md#overlays-de-datos-en-jars-fabric)

Las dimensiones por ruido pueden declarar una lista `multi_noise` con parámetros climáticos propios y biomas vanilla. [Formato y pruebas](docs/hybrid/AOT.md#listas-de-biomas-por-clima-en-jars-fabric)

Los JAR Fabric de datos también pueden añadir etiquetas de biomas o ampliar etiquetas vanilla. Se usan en consultas de juego y se sincronizan con el cliente Java 26.3. [Etiquetas de biomas](docs/hybrid/AOT.md#etiquetas-de-biomas-en-jars-fabric)

También puedes instalar JAR de datos con biomas propios para dimensiones planas o por ruido. El cliente recibe el registro al conectarse y los chunks guardan el nombre completo del bioma. Conserva sus definiciones para reabrir el mundo. [Biomas propios](docs/hybrid/AOT.md#biomas-propios-en-jars-fabric)

Los generadores de ruido también pueden elegir ajustes, funciones y parámetros de octavas declarados por los JAR en `mods/`. Las referencias se resuelven por identificador, incluso entre JAR. Al reabrir un mundo, Pumpkin Hybrid comprueba los recursos de generación que usa cada dimensión. [Prueba de densidad](docs/hybrid/AOT.md#densidad-de-terreno-en-jars-fabric) · [Prueba de ruido propio](docs/hybrid/AOT.md#parámetros-de-ruido-en-jars-fabric)

Las funciones de densidad admiten curvas cúbicas anidadas, distancia a un punto y caché. El host ejecutó el grafo de densidad de Nullscape en una dimensión de prueba con esos contratos. [Comparación con Fabric](docs/hybrid/AOT.md#curvas-de-densidad-en-jars-fabric)

Los ajustes de ruido también pueden seleccionar reglas de material de los JAR instalados. Las condiciones admitidas usan biomas, umbrales de ruido y profundidad de suelo o techo. [Prueba de materiales](docs/hybrid/AOT.md#reglas-de-material-en-jars-fabric)

Un JAR puede sustituir ajustes de ruido vanilla si declara qué generador de dimensión los selecciona. El host verifica esos ajustes al reabrir el guardado. [Ajustes de ruido vanilla](docs/hybrid/AOT.md#reemplazo-de-ajustes-de-ruido-vanilla)

## Preparar una partida con dimensiones, generación y plugins

Con el lanzador y el host de contenido compilados como arriba, usa una instancia nueva.

```bash
launcher=./target/debug/pumpkin-hybrid-compat
"$launcher" prepare-content-aot .local/worldgen-instance --worldgen --command-blocker
"$launcher" check-content-aot .local/worldgen-instance
"$launcher" prepare-content-client .local/worldgen-client --instance .local/worldgen-instance
"$launcher" run-content-aot .local/worldgen-instance "$content_host" 25596
```

`--worldgen` descarga los JAR originales de Every Mining Dimension, Amplified Nether, Simple Playtime Command, HNoJoinMessage y SimpleJoinMessages. `--command-blocker` añade el filtro de comandos y su configuración inicial. El lanzador verifica todos los hashes y el inventario combinado antes de instalar los archivos. Repetir la preparación conserva los JAR verificados, incluso renombrados, y la configuración existente.

En el launcher de Minecraft, usa `.local/worldgen-client` como directorio de un perfil 26.3 con Fabric Loader 0.20.1 y conecta a `127.0.0.1:25596`. `prepare-content-client` instala Fabric API y el mod de dimensiones para el cliente. Puedes quitar HNoJoinMessage de `plugins/` después de preparar la instancia si quieres ver los anuncios de SimpleJoinMessages. [Verificación desde una carpeta vacía](docs/hybrid/AOT.md#instalación-automática-del-perfil-de-generación)

## Dimensiones mineras en Pumpkin 26.3

Usa el mismo host de contenido recién compilado. El lanzador descarga Every Mining Dimension Fabric 3.0.0 y verifica el JAR original.

```bash
./target/debug/pumpkin-hybrid-compat prepare-content-aot .local/mining-instance --mining-dimensions --command-blocker
./target/debug/pumpkin-hybrid-compat check-content-aot .local/mining-instance
./target/debug/pumpkin-hybrid-compat prepare-content-client .local/mining-client --instance .local/mining-instance
./target/debug/pumpkin-hybrid-compat run-content-aot .local/mining-instance "$content_host" 25596
```

En el launcher de Minecraft, usa `.local/mining-client` como directorio de juego de un perfil Minecraft 26.3 con Fabric Loader 0.20.1. El comando de preparación ya copia el mod original y Fabric API. Conecta a `127.0.0.1:25596`. Desde la consola, coloca un bloque de prueba cerca del jugador en el Overworld.

```text
setblock 8 64 8 everyminingdimension:teleport_overworld_mining_dimension
```

Haz clic derecho sobre el bloque. El jugador viajará a la dimensión minera correspondiente. Allí se crea otro bloque a Y=64 para volver al origen. Los otros dos bloques se llaman `teleport_nether_mining_dimension` y `teleport_end_mining_dimension`. Conserva el JAR al volver a abrir el mundo. [Alcance de la prueba](docs/hybrid/AOT.md#bloques-de-teletransporte-minero)

## Piloto AOT en Pumpkin 26.3

En Linux, desde este workspace y con Rust 1.100, `curl` y un enlazador C:

```bash
cargo build --locked --release -p pumpkin-hybrid-compat -p pumpkin-hybrid-host
./target/release/pumpkin-hybrid-compat prepare-aot .local/pumpkin-aot
./target/release/pumpkin-hybrid-compat run-aot .local/pumpkin-aot ./target/release/pumpkin-hybrid-host
```

`prepare-aot` descarga los dos JAR originales en los directorios `mods/` y `plugins/` de la instancia. Comprueba el SHA-256 de cada archivo y verifica los existentes al repetir. `run-aot` vuelve a verificar los hashes y arranca el host en ese directorio. Usa la configuración normal de Pumpkin con los plugins habilitados. La primera ejecución necesita `cc` para enlazar los módulos y escribe el resultado en `.aot-cache/`. [Versiones y hashes fijados](aot-artifacts.lock)

La consola admite `execute positioned -0.01 49.5 44.999 run aotblockpos`, que devuelve `AOT BlockPos -1 50 44`. En el cliente, `/aotblockpos` calcula la posición de bloque del origen del comando y `/aotsafepos` busca un destino en los bloques cargados. La búsqueda devuelve las coordenadas al jugador. [Alcance de las consultas del mundo](docs/hybrid/AOT.md#búsqueda-nativa-con-lecturas-del-mundo)

También puedes pasar rutas explícitas al host desde el directorio de instancia. El argumento `--bukkit` es opcional.

```bash
/ruta/al/binario/pumpkin-hybrid-host /ruta/teleport_commands-merged-26.3-v1.3.5.jar \
  --bukkit /ruta/HNoJoinMessage-1.0.0.jar
```

Con un jugador conectado, `/worldspawn` busca una posición segura alrededor del punto de aparición del Overworld y pide a Pumpkin que mueva al jugador. `/worldspawn true` solicita el punto de aparición directamente. La búsqueda necesita que las zonas consultadas estén cargadas. [Prueba de /worldspawn](docs/hybrid/AOT.md#worldspawn-en-pumpkin)

`/sethome <nombre>` guarda un hogar. `/home` vuelve al primer hogar guardado y `/home <nombre>` selecciona otro. El almacenamiento usa `TeleportCommands/storage.json` dentro de la carpeta del mundo de la instancia. Un hogar predeterminado existente se lee desde ese archivo. [Persistencia y alcance](docs/hybrid/AOT.md#hogares-persistentes-en-pumpkin)

Para incorporar CommandBlocker 1.7.2, añade `--command-blocker` tanto a `prepare-aot` como a `run-aot`. La configuración de ejemplo bloquea `/worldspawn` para jugadores sin permiso de excepción. Puedes editar `plugins/CommandBlocker/config.yml` en la instancia y reiniciar. [Configuración y alcance](docs/hybrid/AOT.md#autorización-de-worldspawn-con-commandblocker)

### Activar Clumps

Desde este workspace en `feature/compat-runtime`, construye el host experimental una vez. El script crea un worktree desde el commit actual en el directorio nuevo que le indiques y aplica allí los puntos de extensión de Pumpkin. Usa Rust 1.100.0.

```bash
clumps_host=$(bash tools/build-clumps-host.sh .local/clumps-host)
./target/release/pumpkin-hybrid-compat prepare-aot .local/pumpkin-clumps --clumps
./target/release/pumpkin-hybrid-compat run-aot .local/pumpkin-clumps "$clumps_host" --clumps
```

En los siguientes arranques, usa como host el binario que imprimió el script. Con el directorio del ejemplo queda en `.local/clumps-host/pumpkin-hybrid-compat/target/release/pumpkin-hybrid-host`. El lanzador añade el JAR original de Clumps a `mods/`, y el host genera su ELF en el primer arranque. Puedes activar `--command-blocker` en las mismas órdenes. La fusión durante el tick, el guardado y la recogida se probaron con un cliente 26.3. [Alcance y prueba](docs/hybrid/AOT.md#fusión-experimental-de-orbes-nuevos-en-pumpkin)

Para aplicar cambios en un JAR, reinicia la instancia. Pumpkin suprime los anuncios de entrada y salida según el resultado del ELF de HNoJoinMessage. `plugin unload HNoJoinMessage` restaura los anuncios durante esa ejecución. La ampliación a más comandos y a otras APIs de plugins sigue en la hoja de ruta. [JAR de Teleport Commands](https://cdn.modrinth.com/data/3ne670on/versions/EDcoFIQF/teleport_commands-merged-26.3-v1.3.5.jar) · [JAR de HNoJoinMessage](https://cdn.modrinth.com/data/epuCx51k/versions/TUxQOobU/HNoJoinMessage-1.0.0.jar) · [Alcance del piloto](docs/hybrid/AOT.md)

## Instancia Java de referencia

El lanzador disponible reproduce un perfil de comparación con **Minecraft Java 1.21.1, NeoForge 21.1.192 y Arclight FeudalKings 1.0.1**.

Desde este directorio, con Cargo, Java 21 y `curl`:

```bash
cargo run --locked -- prepare
cargo run --locked -- prepare-client
```

Si aceptas la [EULA de Minecraft](https://www.minecraft.net/eula), ejecuta:

```bash
cargo run --locked -- prepare --accept-eula
cargo run --locked -- run
```

En un checkout ya preparado también puedes ejecutar `./target/debug/pumpkin-hybrid-compat run`. En la consola del servidor, `stop` guarda el mundo y cierra el proceso.

- `.instance/` contiene el servidor, el mundo, `server.properties`, `mods/` y `plugins/`. La configuración inicial escucha en `127.0.0.1:25575` con autenticación online. `prepare` conserva la configuración existente.
- Instala el cliente Minecraft 1.21.1 con NeoForge 21.1.192. Copia los tres JAR de `.client/mods/` a la carpeta de mods de ese perfil y conecta a `127.0.0.1:25575`. El JAR de LuckPerms reside en el servidor.
- El lanzador busca Java en `PUMPKIN_COMPAT_JAVA`, en `.local/java/bin/java` y en `PATH`, por ese orden. Arclight descarga las dependencias de Minecraft y NeoForge en el primer arranque. Los JAR fijados en [artifacts.lock](artifacts.lock) se comprueban por SHA-256 al preparar y al ejecutar.

## Estado

[Ensayo nativo con tres mods y un plugin](docs/hybrid/AOT.md#tres-mods-fabric-y-un-plugin-bukkit-en-pumpkin) · [Referencia con tres mods](docs/hybrid/REFERENCE.md) · [Prueba de LuckPerms sobre Pumpkin](docs/hybrid/NATIVE.md) · [Piloto de Teleport Commands](docs/hybrid/TELEPORT.md) · [Arquitectura](docs/hybrid/ARCHITECTURE.md) · [Hoja de ruta](docs/hybrid/ROADMAP.md)

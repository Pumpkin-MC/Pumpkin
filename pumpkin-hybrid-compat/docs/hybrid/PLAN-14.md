# Fila 14: comprobación de los mods del cliente

Plan y especificación (04-12-2026). Estado: pendiente.

## Objetivo

Cuando un cliente entra en una instancia, Pumpkin decide si puede jugar igual que el servidor real del cargador y de la versión de esa instancia. Si no puede, lo desconecta con el mismo mensaje que daría ese servidor; si el cargador lista los mods que faltan, Pumpkin también los lista. Si puede, sincroniza los registros para que el cliente y el servidor usen los mismos IDs.

Es general: vale para cualquier mod, cargador (Fabric, NeoForge, Forge) y versión de instancia (26.3, 1.21.1 y las que se añadan). Añadir un mod no requiere código: lo que el cliente necesita se deduce del propio mod.

## Estado de partida

- Fabric 26.3: el parche `fabric-registry-sync` envía `fabric:registry/sync` en la fase de configuración. Si el cliente no anuncia ese canal, lo echa con «Fabric API registry sync is required» (medido con XP Tome, [AOT](AOT.md)). Solo mira el canal, no los mods, y el texto está fijado en el parche.
- Instancias de otra versión: el host echa a los clientes de otra versión ([instancias de 1.21.1](AOT.md#instancias-de-mods-para-minecraft-1211)). Un cliente 1.21.1 con mods no recibe la sincronización de registros de 1.21.1, y el traductor de protocolo solo conoce los IDs vanilla.
- NeoForge y Forge: no hay negociación. Un cliente vanilla entra aunque la instancia tenga contenido de mods y luego no ve bien ese contenido.

## Qué hacen los servidores reales

Antes de implementar nada, se mide cada cargador en cada versión con su servidor real, igual que en la fila 10. A grandes rasgos:

- **Fabric.** Fabric API sincroniza los registros marcados como sincronizables que tienen entradas de mods. Si el cliente no puede recibirlos, lo desconecta. Además, cada mod puede añadir sus propias tareas de configuración o exigir canales.
- **NeoForge.** En la fase de configuración se negocian los canales (`payload`) que registra cada mod, con su versión y si son opcionales, y se sincronizan los registros. Si faltan canales obligatorios, desconecta con una pantalla que lista los mods que faltan o cuya versión no coincide.
- **Forge.** Es el *handshake* de FML: intercambio de la lista de mods y de canales, y sincronización de registros. Cambia entre versiones.

Lo que diga la medición manda sobre este resumen: canales, orden de paquetes, textos y claves de traducción.

## Diseño

### 1. Perfil de handshake por cargador y versión

Es un archivo de datos por cada `(cargador, versión)`: los pasos de la fase de configuración, los canales, el formato de cada mensaje y los textos de desconexión, con sus claves de traducción si el cliente los traduce. Se genera con el arnés de medición (etapa 1), como `tools/version_diff.py` genera las diferencias de versión. El código que ejecuta el handshake es uno solo y lee el perfil.

### 2. Requisitos de la instancia, deducidos de sus mods

El lanzador los calcula al preparar la instancia y se los pasa al host junto a la versión:

- **Entradas de registro de mods** en registros sincronizables. Se toman de los registros que el host ya hace desde el bytecode y los datos de cada mod.
- **Canales que registran los mods**, con su versión y si son opcionales. Se toman de las llamadas a la API de red del cargador que el compilador ya recorre: `PayloadTypeRegistry` y `ServerConfigurationNetworking` en Fabric, `RegisterPayloadHandlersEvent` en NeoForge y `SimpleChannel`/`EventNetworkChannel` en Forge.
- **Metadatos de entorno**: `environment` de `fabric.mod.json`, `displayTest` y `side` de `mods.toml`. Un mod solo de servidor no exige nada al cliente.
- **Tareas de configuración de los mods**: se ejecutan como código compilado del mod. Así, las comprobaciones propias de un mod salen de su código, no de código escrito para él.

Los plugins Bukkit nunca exigen nada al cliente.

Si la instancia no exige nada (solo mods de servidor o plugins), entra un cliente vanilla, como en el servidor real (Clumps, FallingTree o plugins, por ejemplo).

### 3. Un gancho en la fase de configuración

El parche `fabric-registry-sync` se sustituye por un gancho general en la fase de configuración del motor: el motor pasa al host los mensajes de plugin y el `SAcknowledgeFinishConfig`, y el host responde con enviar, esperar, terminar o desconectar con un componente de texto. El handshake vive en el host, con el perfil y los requisitos. El parche del motor queda pequeño, como pide [mantener el núcleo de Pumpkin](ARCHITECTURE.md).

El orden de comprobaciones es este:

1. Versión del cliente frente a la de la instancia. Ya existe.
2. Handshake del cargador según su perfil.
3. Sincronización de registros.

### 4. Instancias de otra versión

En una instancia 1.21.1, el handshake y la sincronización usan el perfil 1.21.1. Los paquetes de configuración pasan por el traductor de protocolo, y el traductor aprende los IDs de las entradas de los mods (los que se envían en la sincronización) además de los vanilla. Esto cubre la etapa 5 de [VERSIONS.md](VERSIONS.md#etapas-del-perfil-1211).

### 5. Mensajes

El texto es el del servidor real: si usa clave de traducción, se envía la clave y el cliente la muestra en su idioma. No se inventan textos propios. La lista de mods que faltan sale de los requisitos de la instancia (nombre, id y versión, como el cargador).

## Etapas

1. **Medición.** El arnés (`handshake.py` ampliado) graba con cada servidor real los paquetes de configuración y el resultado de cada cliente de la matriz. Sale el perfil de cada `(cargador, versión)` del corpus.
2. **Requisitos.** El lanzador calcula los requisitos de la instancia y los escribe en `.aot-cache`; el host los lee. Se prueba que un mod nuevo del corpus no necesita código.
3. **Gancho general.** El parche de configuración genérico sustituye a `fabric-registry-sync`. Fabric 26.3 da el mismo resultado que hoy y que Fabric real.
4. **Fabric 1.21.1** a través del traductor, con IDs de mods. Caso: Cobblemon.
5. **NeoForge y Forge**, con sus perfiles.
6. **Matriz completa** frente a los servidores reales, y no regresión de las filas 3 a 11.

## Matriz de verificación

Por cada instancia del corpus, cada cliente se compara con el servidor real del cargador y de la versión. Se comparan tres cosas: si entra o no, el componente de desconexión (JSON) y, si entra, los IDs de registro que recibe y el contenido que ve.

| Cliente | Qué se espera |
| --- | --- |
| Vanilla | Entra solo si la instancia no exige nada. |
| Cargador sin mods | Desconexión del cargador, con la lista si el cargador la da. |
| Cargador con todos los mods | Entra y ve el contenido. |
| Cargador al que le falta un mod | Desconexión que nombra ese mod si el cargador lo hace. |
| Cargador con otra versión de un mod | Lo que haga el servidor real (entra o rechaza por versión de canal). |
| Cargador con un mod extra solo de cliente | Entra. |
| Otra versión de Minecraft | Rechazo de versión, como ya ocurre. |

Corpus mínimo:

| Instancia | Caso |
| --- | --- |
| XP Tome (Fabric 26.3) | Contenido Fabric en la versión nativa |
| Cobblemon y su modpack (Fabric 1.21.1) | Otra versión, canales propios y muchos mods |
| Crate Delight o Macaw's Trapdoors (NeoForge 26.3) | Negociación de NeoForge |
| Un mod Forge 26.3 de la fila 10 con contenido | Handshake de Forge |
| Clumps o FallingTree con plugins | Solo servidor: entra un cliente vanilla |

## Criterios de la fila 14

1. Todas las celdas de la matriz coinciden con el servidor real del corpus, en frío y en caliente.
2. Ningún mod del corpus tiene código propio en el handshake. Para añadir uno basta con instalarlo.
3. Para añadir un cargador o una versión basta con un perfil medido, sin cambiar el código del handshake.
4. Las filas 3 a 11 siguen pasando, y un cliente vanilla sigue entrando en las instancias sin requisitos.

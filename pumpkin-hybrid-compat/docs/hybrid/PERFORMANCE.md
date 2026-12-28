# Medición del consumo

El banco de pruebas Linux prepara tres líneas base con el mismo binario optimizado de Pumpkin. La primera ejecuta Pumpkin solo, la segunda añade PatchBukkit y LuckPerms, y la tercera incorpora Fabric Loader y Teleport Commands. Los dos últimos perfiles ejecutan extensiones en una JVM de referencia. Se requiere un entorno con la preparación de [PatchBukkit](NATIVE.md) y [Fabric](TELEPORT.md).

Prepara tres directorios de prueba con la misma copia del mundo, semilla y configuración de red. Las instancias se arrancan secuencialmente y pueden usar el mismo puerto de loopback. Usa los mismos valores de heap Java en los dos perfiles que incorporan PatchBukkit. Deja listas las cachés de Paper y dependencias Java para que la red quede fuera de la medición.

```bash
python3 benchmarks/idle.py /ruta/al/binario/pumpkin \
  --vanilla /ruta/a/vanilla \
  --patchbukkit /ruta/a/patchbukkit \
  --fabric /ruta/a/fabric \
  --logs /ruta/nueva/a/logs > idle-results.json
```

Por defecto el programa rota el orden durante tres rondas. En cada instancia espera al cargador correspondiente, da 15 segundos de estabilización y mide 30 segundos con cero jugadores. La salida JSON contiene el tiempo desde el lanzamiento hasta el mensaje de disponibilidad, la mediana de RSS durante la ventana, el máximo de RSS desde el arranque y el CPU como porcentaje de un núcleo lógico. Los valores de P50, P95 y P99 provienen de los últimos 100 ticks registrados por el propio motor al acabar la ventana. La JVM embebida forma parte del proceso medido. El arranque medido parte del binario de Pumpkin y excluye la comprobación previa del lanzador.

Esta comparación establece el coste fijo de los perfiles de referencia. Para medir el coste por jugador y por mod hace falta repetir con la misma carga, movimientos y acciones. La comparación de la arquitectura AOT requiere módulos nativos ejecutables y un escenario equivalente en Fabric, Paper o Arclight.

## Resultados en reposo del 18 de noviembre de 2026

Tres rondas en Linux 7.3.4-1-cachyos sobre un Intel Core i7-9750H de 12 hilos. Los perfiles usaron Pumpkin 26.3 optimizado, semilla `1` y cero jugadores. Para los dos perfiles de referencia Java se configuró un heap inicial de 256 MiB y un máximo de 1 GiB. Las nueve ejecuciones alcanzaron 20 TPS y entregaron 100 muestras de tick al final de cada ventana. Se confirmó en los logs el inicio de LuckPerms en seis ejecuciones y el registro de Teleport Commands en tres.

| Perfil | Arranque (s) | RSS durante la ventana (MiB) | Pico RSS (MiB) | CPU (% de un núcleo) | MSPT | P50 (ms) | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pumpkin sin extensiones | 0,102 | 78,7 | 78,7 | 1,33 | 0,16 | 0,16 | 0,22 | 0,26 |
| Pumpkin + PatchBukkit + LuckPerms, JVM | 9,216 | 1 067,3 | 1 067,3 | 3,33 | 0,32 | 0,32 | 0,40 | 0,49 |
| Pumpkin + PatchBukkit + LuckPerms + Fabric Loader + Teleport Commands, JVM | 10,616 | 1 037,2 | 1 037,3 | 3,30 | 0,33 | 0,33 | 0,44 | 0,53 |

Cada celda representa la mediana de las tres rondas de su perfil. Los resultados corresponden a una carga de reposo y excluyen el compilador y la ejecución AOT.

## Perfiles AOT en reposo

Usa el mismo binario `pumpkin-hybrid-host` compilado con `cargo build --locked --release -p pumpkin-hybrid-host` para los dos perfiles. Copia el mismo mundo y la misma configuración a dos directorios. Arranca cada uno una vez y ejecuta `stop` después de que el servidor anuncie que está listo. En el primero pasa el JAR de Teleport Commands. En el segundo añade `--bukkit` y el JAR de HNoJoinMessage. Esto deja los módulos nativos preparados en la caché de cada instancia. [JAR y arranque](../../README.md#piloto-aot-en-pumpkin-263)

```bash
python3 benchmarks/idle.py /ruta/al/binario/pumpkin-hybrid-host \
  --aot-teleport /ruta/a/teleport \
  --aot-hybrid /ruta/a/hybrid \
  --teleport-jar /ruta/teleport_commands-merged-26.3-v1.3.5.jar \
  --bukkit-jar /ruta/HNoJoinMessage-1.0.0.jar \
  --logs /ruta/nueva/a/logs > idle-aot-results.json
```

El banco exige caché caliente durante las mediciones AOT. Para incluir los perfiles previos en la misma ejecución, pon el binario estándar de Pumpkin como primer argumento y especifica el del piloto en `--aot-binary`. Los resultados se interpretan por perfil y carga funcional. Los perfiles anteriores ejecutan funcionalidades distintas a los casos nativos actuales.

### Resultados AOT del 18 de noviembre de 2026

Se usó el mismo host optimizado con Rust 1.100.0 en Linux 7.3.4-1-cachyos, Intel Core i7-9750H de 12 hilos, copias del mismo mundo y cero jugadores. Se verificaron tres rondas alternadas por perfil, con 15 segundos de estabilización y ventanas de 30 segundos. Las seis ejecuciones reutilizaron los módulos esperados, se mantuvieron en 20 TPS y terminaron guardando el mundo.

| Perfil AOT | Arranque (s) | RSS durante la ventana (MiB) | Pico RSS (MiB) | CPU (% de un núcleo) | MSPT | P50 (ms) | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Método de Teleport Commands | 0,102 | 74,5 | 74,5 | 1,37 | 0,18 | 0,17 | 0,25 | 0,46 |
| Método de Teleport Commands y callbacks de HNoJoinMessage | 0,101 | 74,4 | 74,4 | 1,40 | 0,19 | 0,19 | 0,27 | 0,35 |

Las celdas muestran las medianas de las tres rondas. El arranque se sondeó cada 100 ms. Estas cifras miden el coste fijo de mantener cargados los módulos con caché caliente. El coste de ejecutar callbacks y comandos con jugadores requiere una carga que los invoque.

## Redes activas de Tech Reborn en Fabric 26.3 y Pumpkin

El banco crea dos mundos planos en Fabric 26.3 con semilla `1`. En uno activa 64 redes independientes dentro de un chunk forzado. Cada red tiene un generador, ocho tramos de estaño y un depósito orientado al este. El otro mundo conserva el mismo terreno, reglas y chunk forzado y sirve de línea base. Se ejecutan copias de esos archivos Anvil en ambos servidores. El banco comprueba que cada depósito gana 10 unidades por tick entre dos lecturas con el mundo congelado. [Contrato de la red de estaño](AOT.md#red-de-estaño-en-pumpkin)

Usa Python 3.11 o posterior. Prepara una instancia Java con los JAR de referencia, `fabric-server.jar` y su primer arranque completado, y una instancia nativa con los seis módulos en `.aot-cache/`. Compila el host de contenido con `cargo +1.100.0 build --release` sobre el manifiesto de `tests/experiments/cooking-pot-world` del checkout aislado. El directorio de resultados debe ser nuevo. [Instancia Java de referencia](REFERENCE.md#tres-mods-en-una-instancia-fabric-263) · [Preparación nativa](../../README.md#ensayo-nativo-con-tres-mods-y-un-plugin)

```bash
python3 benchmarks/tin_networks.py \
  --java /ruta/a/java25/bin/java \
  --launcher /ruta/a/pumpkin-hybrid-compat \
  --host /ruta/a/release/cooking-pot-world-test \
  --fabric-template /ruta/a/fabric-26.3 \
  --native-template /ruta/a/content-instance \
  --work /ruta/nueva/a/tin-networks > tin-networks.json
```

El banco mide tres rondas alternadas, con ocho segundos de estabilización y diez segundos de muestreo por perfil. Registra CPU, RSS, arranque y el informe de los últimos 100 ticks. Verifica los hashes de los mods en ambos perfiles, Fabric Loader 0.20.1 en Java y seis módulos de caché sin JVM en Pumpkin. Fabric ejecuta los mods completos y carga las dimensiones Java. El host nativo ejecuta los contratos implementados de los tres mods y carga HNoJoinMessage. La sesión tiene cero jugadores. Las cifras se aplican a esta carga de maquinaria y a las dos implementaciones probadas.

### Resultados del 19 de noviembre de 2026

Las doce ejecuciones se limitaron a cuatro núcleos físicos del Intel Core i7-9750H en Linux 7.3.4-1-cachyos. Se usaron el host optimizado con Rust 1.100.0 y Temurin 25.0.5+8 con heap inicial de 384 MiB y máximo de 1.200 MiB. Cada celda es la mediana de tres rondas. En cada ejecución con redes, los 64 depósitos ganaron 2.040 unidades en 204 ticks entre lecturas. El intervalo verificado incluye los comandos de consulta y congelación que cierran la ventana de muestreo.

| Servidor y carga | Arranque (s) | RSS (MiB) | Pico RSS (MiB) | CPU (% de un núcleo) | MSPT | P50 (ms) | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pumpkin AOT, 0 redes | 0,301 | 84,6 | 84,6 | 0,1 | 0,04 | 0,03 | 0,06 | 0,09 |
| Fabric Java, 0 redes | 9,921 | 694,4 | 694,4 | 1,2 | 0,10 | 0,10 | 0,20 | 0,30 |
| Pumpkin AOT, 64 redes | 0,301 | 90,8 | 90,8 | 2,3 | 1,12 | 1,09 | 1,40 | 1,72 |
| Fabric Java, 64 redes | 9,824 | 699,1 | 699,2 | 2,6 | 0,80 | 0,80 | 0,90 | 1,20 |

Con 512 tramos activos, Pumpkin AOT usó el 13 % de la memoria residente de Fabric y registró 1,12 ms por tick frente a 0,80 ms. La medición fija una referencia para reducir el coste de las redes en Pumpkin. La concurrencia entre chunks y la comparación de carga de juego con Paper o Arclight siguen pendientes.

### Lecturas de vecinos y estados de cable

Una compilación instrumentada separó el recorrido y el reparto de las redes. En tres muestras de 100 ticks con 64 redes, el recorrido costó entre 0,56 y 0,58 ms por tick y el reparto entre 0,26 y 0,27 ms por tick. La versión optimizada consulta una vez el estado cargado de cada vecino y reutiliza ese ID para identificar el cable o el puerto. Los 64 estados de conexiones para el estaño seco y sin cubierta se calculan al registrar el bloque. El recorrido mantiene las comprobaciones de entidades y vuelve a consultar la topología del mundo en cada tick.

Se compararon los dos binarios optimizados de Pumpkin, con la instrumentación retirada, sobre copias del mismo mundo de 512 cables. Se alternó el orden en tres rondas y se mantuvieron el equipo, la afinidad de CPU y las ventanas anteriores. Cada depósito ganó 2.040 unidades en 204 ticks en las seis ejecuciones.

| Pumpkin AOT, 64 redes | RSS (MiB) | CPU (% de un núcleo) | MSPT | P50 (ms) | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Antes | 91,7 | 2,4 | 1,12 | 1,10 | 1,40 | 1,75 |
| Después | 91,7 | 1,8 | 0,86 | 0,85 | 1,06 | 1,46 |

El tiempo medio por tick bajó un 23 % en esta prueba. Los resultados de Fabric en la tabla anterior corresponden a otra serie de ejecuciones.

### Redes de estaño con un cliente Fabric conectado

Añade `--client-command /ruta/al/ejecutable` al comando anterior para medir con un jugador. El banco llama al ejecutable con dos argumentos, el puerto local y el nombre del jugador. El ejecutable mantiene el cliente arrancado en el mismo grupo de procesos y envía su salida a `<jugador>/client.log`. Usa los mismos JAR de Fabric en el cliente para ambas instancias.

Compila `MenuProbe.java` con Java 25 y el classpath del cliente Minecraft 26.3 y Fabric API. Empaqueta las clases y `fabric.mod.json` en un JAR en `mods/` del cliente. Activa la sonda con `-Dpumpkin.probe.benchmark=true` en la JVM del cliente. Un ejecutable de conexión con PortableMC puede usar esta invocación desde una sesión gráfica o bajo Xvfb. [Sonda Fabric](../../tests/fixtures/cooking-pot-client/MenuProbe.java)

```bash
#!/usr/bin/env bash
exec portablemc --main-dir /ruta/al/cliente start fabric:26.3:0.20.1 \
  --mc-dir /ruta/a/la/instancia-del-cliente --jvm /ruta/a/java25/bin/java \
  --jvm-arg=-Dpumpkin.probe.benchmark=true \
  --join-server 127.0.0.1 --join-server-port "$1" --username "$2"
```

El banco fija la distancia de visión y simulación de ambos servidores en cinco chunks. Configura también la distancia de renderizado del cliente en cinco. El jugador permanece sobre una plataforma en el chunk de las redes. La medición comienza después de que el cliente confirme los 49 chunks del cuadrado central y se estabilice durante ocho segundos por defecto. El servidor verifica al jugador antes y después de la ventana, y el banco invalida la muestra si algún depósito recibe una cantidad de energía distinta de 10 unidades por tick. CPU y RSS corresponden al proceso del servidor. La medición excluye el inicio de sesión y el envío inicial de chunks.

En tres rondas alternadas, se usó el host con soporte de batería roja y el mismo perfil Fabric 26.3 con Temurin 25.0.5. Los servidores se limitaron a cuatro núcleos físicos del i7-9750H. El cliente ejecutó con Xvfb y un límite de 30 FPS en los otros dos núcleos físicos. Cada ventana duró diez segundos. Las celdas muestran la mediana de tres rondas y los percentiles provienen de 100 ticks por ronda.

| Servidor y carga con un jugador | RSS (MiB) | Pico RSS (MiB) | CPU (% de un núcleo) | MSPT | P50 (ms) | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pumpkin AOT, 0 redes | 113,1 | 113,1 | 0,4 | 0,11 | 0,11 | 0,15 | 0,18 |
| Fabric Java, 0 redes | 749,3 | 750,3 | 3,7 | 0,50 | 0,50 | 0,70 | 0,80 |
| Pumpkin AOT, 64 redes | 119,3 | 119,3 | 2,3 | 0,97 | 0,94 | 1,12 | 1,47 |
| Fabric Java, 64 redes | 756,0 | 756,4 | 4,9 | 1,10 | 1,00 | 1,30 | 1,90 |

Los 64 depósitos recibieron 2.040 unidades en 204 ticks en las seis ejecuciones con tramos activos. Las seis ejecuciones de Pumpkin cargaron los módulos nativos del perfil con la caché caliente y sin JVM. La carga de este ensayo fue un jugador inmóvil y redes de estaño en un solo chunk.

### Dos clientes en movimiento y CommandBlocker

Al comando de redes con cliente, añade `--players 2 --moving --command-blocker`. Prepara la plantilla nativa con CommandBlocker y arráncala una vez con la misma compilación del host para llenar la caché. El lanzador de clientes debe usar una instancia de cliente distinta por nombre. En el ejemplo anterior, cambia `--mc-dir` a una ruta como `"/ruta/a/clientes/$2"` y pasa `-Dpumpkin.probe.benchmark.peer=$PUMPKIN_BENCHMARK_PEER` a la JVM. Añade también `-Dpumpkin.probe.benchmark.moving=true` cuando `PUMPKIN_BENCHMARK_MOVING` sea `1`. Copia los mismos JAR, la sonda y los ajustes de vídeo a ambos directorios. [Instalación de CommandBlocker](../../README.md#ensayo-nativo-con-tres-mods-y-un-plugin)

El banco conecta a un cliente cada vez y espera a que reciba los 49 chunks iniciales. Tras estabilizarse ambos, el banco comprueba sus posiciones y los coloca a la entrada de dos carriles paralelos. Cada cliente camina hacia el sur mediante su tecla de avance. Al acabar la ventana el servidor comprueba que cada jugador cruzó al menos un borde de chunk, siguió en su carril y conservó la altura del suelo. El JSON registra la distancia de cada jugador y la energía ganada por depósito. Pumpkin verifica siete ELF reutilizados, ausencia de JVM en el servidor y carga de CommandBlocker. La referencia ejecuta los tres mods completos en Fabric Java. La actividad medida es el movimiento y las redes de estaño.

Las tres rondas iniciales alternadas usaron el host optimizado con Rust 1.100.0 y Temurin 25.0.5+8 en Linux 7.3.4-1-cachyos. Cada servidor tuvo cuatro núcleos físicos del Intel Core i7-9750H. Ambos clientes se limitaron a 30 FPS con Xvfb en los otros dos núcleos físicos. Cada celda contiene la mediana de tres pasadas de diez segundos. Cada jugador caminó entre 42,76 y 43,40 bloques. En las seis pasadas con 64 redes, cada depósito ganó 2.140 unidades en 214 ticks entre lecturas, incluidos los comandos entre la ventana y las lecturas.

| Servidor con dos jugadores | Arranque (s) | RSS (MiB) | Pico RSS (MiB) | CPU (% de un núcleo) | MSPT | P50 (ms) | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pumpkin AOT, 0 redes | 0,402 | 109,1 | 111,3 | 4,5 | 0,32 | 0,31 | 0,40 | 0,65 |
| Fabric Java, 0 redes | 10,112 | 745,7 | 749,9 | 13,8 | 0,60 | 0,40 | 1,50 | 8,20 |
| Pumpkin AOT, 64 redes | 0,502 | 116,9 | 118,3 | 6,5 | 1,20 | 1,18 | 1,51 | 1,79 |
| Fabric Java, 64 redes | 10,113 | 745,8 | 746,3 | 17,9 | 1,20 | 1,00 | 2,10 | 6,10 |

En el ensayo inicial de conexión simultánea, un cliente Pumpkin se desconectó al intentar confirmar un lote de chunks. Con las conexiones escalonadas, un cliente de cada pasada de Pumpkin registró que la aparición del otro jugador llegó antes de su información de perfil y la descartó. La base experimental `32831d67a` es anterior a la corrección upstream del orden de información y seguimiento de jugadores. [Pumpkin #3708](https://github.com/Pumpkin-MC/Pumpkin/pull/3708)

#### Verificación de la visibilidad entre jugadores

El host de contenido incorpora el orden de entrada de Pumpkin #3708 como parche del checkout aislado. Pumpkin publica la información del jugador antes de activar su seguimiento y delega la aparición de la entidad al gestor de seguimiento existente. Con dos jugadores, el banco exige ahora que el cliente vea la entidad del compañero y, si caminan, que reciba su movimiento hasta cruzar el segundo borde de chunk. La muestra se invalida si algún cliente recibe una aparición antes de la información del jugador. [Parche de orden de entrada](experiments/java-player-tracking-order.patch) · [Sonda Fabric](../../tests/fixtures/cooking-pot-client/MenuProbe.java)

El validador detectó la aparición prematura en el host anterior. En el host actualizado, ambos clientes recibieron los 49 chunks iniciales y vieron la entidad del compañero en un arranque con entradas escalonadas y tres arranques con los clientes lanzados a la vez. Los cuatro procesos de Pumpkin cargaron los siete ELF del perfil sin JVM. La prueba cubre conexiones Java con el cliente Fabric 26.3.

La segunda serie mantuvo el equipo, la afinidad, las ventanas de diez segundos y las tres rondas alternadas. Las 12 pasadas confirmaron visibilidad mutua y movimiento en ambos clientes. Cada jugador recorrió de 42,76 a 43,62 bloques. Los 64 depósitos ganaron 10 unidades por tick, con 2.140 o 2.150 unidades según la duración entre lecturas. La tabla muestra las medianas de las tres pasadas por configuración.

| Servidor con visibilidad mutua | Arranque (s) | RSS (MiB) | Pico RSS (MiB) | CPU (% de un núcleo) | MSPT | P50 (ms) | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pumpkin AOT, 0 redes | 0,402 | 110,9 | 112,2 | 4,6 | 0,29 | 0,29 | 0,40 | 0,59 |
| Fabric Java, 0 redes | 10,312 | 773,3 | 777,6 | 16,8 | 0,60 | 0,40 | 1,20 | 5,90 |
| Pumpkin AOT, 64 redes | 0,503 | 116,7 | 118,5 | 6,5 | 1,19 | 1,19 | 1,38 | 1,65 |
| Fabric Java, 64 redes | 10,112 | 734,1 | 759,8 | 22,2 | 1,10 | 1,00 | 2,00 | 5,40 |

## Reutilización de módulos en el arranque del perfil completo

Se comparó el cambio de caché con `d94a8e67f` en el mismo Intel Core i7-9750H y con Rust 1.100.0 en modo de depuración. Cada uno de los siete pares alternados arrancó una copia del mismo mundo Anvil con cuatro mods Fabric, dos plugins Bukkit y las entradas de caché correspondientes a su binario. Se midió desde el lanzamiento de `run-content-aot` hasta `FABRIC_EXPERIMENT_READY`, sin clientes, con `RAYON_NUM_THREADS=4`. Los catorce arranques cargaron los once ELF sin regenerarlos y se apagaron hasta completar el guardado.

| Versión | Arranque (s) | CPU acumulada del proceso principal (ms) | RSS al anunciar disponibilidad (MiB) |
| --- | ---: | ---: | ---: |
| Anterior | 1,362 | 1 300 | 121,1 |
| Lectura diferida de clases | 1,168 | 1 110 | 118,8 |

La tabla muestra las medianas de las siete pasadas por binario. La medición incluye la comprobación de JAR y dependencias del lanzador. Las cifras de RSS corresponden al final del arranque. Los resultados de carga durante el juego se recogen en el ensayo de redes.

Los once ELF regenerados coincidieron byte por byte con los del host anterior. Con un cliente Fabric se verificaron la colocación de la olla, los permisos de CommandBlocker y los teletransportes. Al reabrir ese mundo, el host recuperó la olla y el hogar y reutilizó los once módulos, con un `PATH` que solo contenía `sha256sum`.

Después se trasladó el cálculo SHA-256 al lanzador Rust. En nueve rondas alternadas de `check-content-aot` con los mismos cuatro mods y dos plugins, el binario de depuración tardó 132,2 ms de mediana con `sha256sum` externo y 130,7 ms con SHA-256 interno y la dependencia `sha2` optimizada. La variante interna sin esa optimización tardó 403,6 ms. La prueba mide la prevalidación hasta la salida del lanzador.

### Lectura de los JAR durante el arranque

El lector de ZIP consulta la posición y vuelve a esa misma posición al terminar cada entrada del directorio central. El lector de JAR conserva el búfer en esas operaciones. Una prueba inicial con `BufReader` directamente recuperó unos 355 MB en el arranque con caché caliente porque los reposicionamientos descartaban el búfer. El lector definitivo usó unos 45 MB, con las mismas verificaciones de integridad.

Se comparó `1eb6a414b` con el nuevo lector en un Intel Core i7-9750H, afinidad en las CPU lógicas 0 a 3, Rust 1.100.0 y compilaciones de depuración. Los dos binarios partieron de sendas copias del mismo guardado con cuatro mods Fabric, dos plugins Bukkit y 11 módulos. Tras un arranque de preparación por versión, se hicieron nueve pares alternando el orden, sin clientes y con `PATH` vacío. La duración va desde el inicio del lanzador hasta la señal de disponibilidad. Linux contabilizó las lecturas y el CPU del proceso que pasa del lanzador al host.

| Lector | Arranque (ms) | CPU (ms) | RSS (MiB) | Llamadas de lectura | Bytes leídos (MB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Anterior | 447,9 | 520 | 115,8 | 79.556 | 44,68 |
| Búfer que conserva la posición | 339,1 | 400 | 119,5 | 2.364 | 45,46 |

Las medianas muestran un 24 % menos de tiempo de arranque y 3,7 MiB más de RSS al anunciar disponibilidad. La pasada inicial con caché fría tardó 872,8 ms antes y 740,7 ms después. Se recompilaron los once ELF en la caché nueva, sus hashes coincidieron con los originales y no volvieron a escribirse en las pasadas calientes. Un cliente Fabric confirmó la olla y el hogar persistentes, la denegación de CommandBlocker y el teletransporte tras descargar el filtro.

Para repetir la comparación, ejecuta el banco con los dos pares de binarios y una instancia completa con un guardado. Conserva el JSON de muestras y los registros en el directorio de resultados.

```bash
taskset -c 0,1,2,3 python3 benchmarks/content_start.py /ruta/instancia /ruta/resultados \
  --before-launcher /ruta/lanzador-anterior --before-host /ruta/host-anterior \
  --after-launcher /ruta/lanzador-actual --after-host /ruta/host-actual
```


### Comprobación del binario del host

Con el mismo banco, equipo, afinidad y perfil de 11 ELF, comparamos `ab8c822e6` con la validación del contrato del host. En nueve pares con caché caliente y `PATH` vacío, la mediana subió de 345,3 ms a 367,4 ms. La mediana de las diferencias por par fue de 21,3 ms. La medición incluye la consulta al ejecutable en un directorio temporal. Las comprobaciones se realizan al arrancar el proceso.

### Saltos dentro del búfer ZIP

`JarReader` conserva la lectura anticipada al avanzar o retroceder dentro del búfer. Se comparó con `41e9f9500` usando `content_start.py`, Rust 1.100.0 en modo de depuración, un Intel Core i7-9750H y afinidad en las CPU lógicas 0 a 3. Cada perfil arrancó desde dos copias del mismo mundo y se midieron once pares alternados en caliente, con `PATH` vacío y sin jugadores. Los 13 ELF de los dos perfiles resultaron idénticos byte a byte a los del lector anterior.

| Perfil | Lector | Arranque (ms) | CPU (ms) | RSS (MiB) | Llamadas de lectura | MB devueltos por lecturas |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Cuatro mods, dos plugins y 11 ELF | Anterior | 354,6 | 410 | 123,5 | 2.417 | 45,64 |
| Cuatro mods, dos plugins y 11 ELF | Nuevo | 356,6 | 400 | 123,7 | 2.299 | 44,88 |
| Dimensión y comando en un JAR, Amplified Nether y SimpleJoinMessages | Anterior | 128,7 | 160 | 125,7 | 950 | 4,27 |
| Dimensión y comando en un JAR, Amplified Nether y SimpleJoinMessages | Nuevo | 126,2 | 160 | 126,3 | 538 | 1,24 |

Las medianas muestran un 43 % menos de llamadas de lectura en el segundo perfil y un 5 % menos en el primero. Los tiempos se solaparon en ambos perfiles. El contador `rchar` registra los bytes devueltos al proceso, incluidos los que ya estaban en la caché del sistema. Cada perfil hizo un arranque en frío por versión para preparar la caché. Un cliente Fabric comprobó el comando, la amatista y la esmeralda de la dimensión reabierta con SimpleJoinMessages y sin JVM.

## Dos comandos Fabric en reposo

Se midieron tres arranques por servidor en Linux 7.3.4-1-cachyos con un Intel Core i7-9750H. Ambos cargaron los mismos dos JAR de prueba, sin jugadores ni plugins, con semilla 881 y las tres dimensiones vanilla habilitadas. Se reabrió el guardado de cada motor en cada ronda. Pumpkin se compiló en depuración con Rust 1.100.0 y reutilizó ambos ELF con `RAYON_NUM_THREADS=4`. Fabric Loader 0.20.1 usó Temurin 25.0.5, Fabric API 0.166.2+26.3, `-Xms384m -Xmx1200m` y `-XX:ActiveProcessorCount=4`. [Prueba de comandos](AOT.md#comandos-fabric-reconocidos-por-bytecode)

Tras la señal de disponibilidad se esperaron dos segundos y se tomaron ocho muestras de RSS, una por segundo. El CPU es el tiempo del proceso dividido por la duración de esa ventana. El arranque se comprobó en intervalos de 100 ms. Los resultados de la tabla son medianas de las tres rondas.

| Servidor | RSS (MiB) | CPU (% de un núcleo) | Arranque (s) |
| --- | ---: | ---: | ---: |
| Pumpkin AOT, caché caliente | 114,5 | 2,37 | 0,10 |
| Fabric en Java | 679,6 | 1,62 | 8,21 |

Las cifras corresponden a reposo con dos comandos pequeños. Queda por medir su coste con jugadores y otros mods activos.

## Bloques repetidores y cargas simultáneas en el End

El banco de pruebas coloca 64 bloques repetidores en un chunk forzado del Overworld. Cada repetidor activo llama a una función con macro que incrementa su propio marcador y ejecuta un `return run` anidado. El control coloca los mismos bloques con la ejecución automática desactivada. El banco comprueba el número de llamadas de cada bloque frente a los ticks transcurridos. [Banco de pruebas](../../benchmarks/function_load.py)

Cada pasada crea un mundo sin jugadores. Fabric usa su plantilla plana con semilla 20261119. Pumpkin usa su generador y la semilla 881 de la plantilla nativa. Cada motor tiene su propio control para medir el coste de activar los repetidores. La prueba de carga de chunks se ejecuta después de medir la CPU, la memoria y los percentiles del tick. Ambos motores cargan Nullscape 2.0.1. La plantilla Fabric incluye Fabric API 0.166.2+26.3 y la nativa incluye el plugin FreshGreeting con su caché AOT caliente. El banco verifica que el host nativo mapea el módulo y ejecuta con `PATH` vacío y sin JVM.

Prepara el checkout aislado con el constructor del host. Compila allí `pumpkin-hybrid-compat/tests/experiments/cooking-pot-world/Cargo.toml` con `cargo +1.100.0 build --locked --release`, `CARGO_PROFILE_RELEASE_LTO=false` y `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`. Usa el ejecutable `cooking-pot-world-test` resultante con un lanzador del mismo contrato. [Constructor del host](../../tools/build-content-host.sh)

En un Intel Core i7-9750H con afinidad en cuatro núcleos físicos se completaron tres rondas por motor y condición. Se esperaron seis segundos y se muestrearon ocho. Fabric Loader 0.20.1 usó Temurin 25.0.5, `-Xms384m -Xmx1200m` y `-XX:ActiveProcessorCount=4`. El host Pumpkin usó `RAYON_NUM_THREADS=4`. Cada pasada activa completó 10.496 llamadas en 164 ticks. Los controles completaron cero.

| Motor | Repetidores | RSS (MiB) | CPU (% de un núcleo) | MSPT medio | p95 (ms) | p99 (ms) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Fabric | Inactivos | 708,3 | 1,87 | 0,30 | 0,40 | 0,50 |
| Fabric | Activos | 765,0 | 8,00 | 0,80 | 1,00 | 1,20 |
| Pumpkin | Inactivos | 131,3 | 0,87 | 0,24 | 0,33 | 0,35 |
| Pumpkin | Activos | 131,2 | 6,75 | 1,77 | 2,26 | 2,52 |

La tabla muestra medianas de las tres pasadas. En cada pasada se tomó una muestra de RSS por segundo y el informe de los últimos 100 ticks. Al activar los repetidores, la mediana de las diferencias por ronda fue de 5,88 puntos de CPU y 1,93 ms de p95 en Pumpkin, y de 6,13 puntos y 0,60 ms en Fabric. Los resultados corresponden a estos mundos y a esta ventana sin jugadores.

En cada ronda activa, las dos solicitudes sobre chunks fríos colocaron oro y los marcadores quedaron en una sola ejecución por solicitud. Pumpkin respondió a consultas mientras ambas seguían pendientes. En Fabric, la primera consulta de cada ronda ya mostró las dos funciones terminadas.

```bash
taskset -c 0-3 python3 -B benchmarks/function_load.py \
  --java /ruta/java25/bin/java --launcher /ruta/lanzador --host /ruta/host-optimizado \
  --fabric-template /ruta/plantilla-fabric --native-template /ruta/plantilla-pumpkin \
  --work /ruta/nueva/repetidores --blocks 64 --rounds 3 --seconds 8 --settle 6
```

El banco escribe una muestra JSON por pasada y conserva el JAR generado, los mundos y los registros en el directorio de trabajo. El JAR de prueba tiene SHA-256 `1dbc3cde62ab77fba108de3a2705fc3b6d84552c3633c2e243e863aa3afed025`. [Comprobación de cadencia y cargas](AOT.md#cadencia-de-los-bloques-repetidores)

## 256 hornos con Better Craftables

El banco prepara 128 hornos y 128 altos hornos en un chunk forzado con semilla `20261119`. Las copias de control contienen los mismos bloques vacíos. En las copias activas todos funden oro en bruto con la receta original de Better Craftables 8.0.0. Antes y después de cada ventana se congela el mundo y se comprueba que los 256 contadores avanzaron exactamente lo mismo que el reloj del mundo. Las mediciones usan cero jugadores y se toman después del arranque y la estabilización.

Cada motor genera su propio mundo inicial. Fabric usa terreno plano y su Fabric API. Pumpkin usa el generador de su plantilla y mantiene SimpleJoinMessages en caché sin JVM. La comparación activa frente a control dentro de cada motor mide el incremento para ese entorno. Los niveles absolutos incluyen diferencias del mundo de fondo, la JVM y el plugin. Los percentiles proceden de los últimos 100 ticks informados por el motor. El pico RSS incluye el arranque de esa pasada. [Banco de pruebas](../../benchmarks/cooking_load.py) · [Artefactos](../../worldgen-artifacts.lock)

```bash
python3 -B benchmarks/cooking_load.py \
  --java /ruta/java25/bin/java \
  --fabric-template /ruta/plantilla-fabric \
  --pumpkin-template /ruta/plantilla-pumpkin \
  --launcher /ruta/release/pumpkin-hybrid-compat \
  --host /ruta/release/cooking-pot-world-test \
  --mod-directory /ruta/jar-original \
  --cpus 0,1,2,3 --rounds 3 --settle 6 --seconds 10 \
  --work /ruta/nueva/hornos > cooking-load.jsonl
```

La plantilla Fabric incluye el servidor 26.3, Fabric Loader, Fabric API y la EULA aceptada para el ensayo. La plantilla Pumpkin aporta `pumpkin.toml` y el JAR original de SimpleJoinMessages en `plugins/`. El banco prepara la caché en un primer arranque. El directorio de trabajo guarda los mundos, los logs y las copias de los JAR usados. La primera línea del JSON indica la afinidad, la ventana y los SHA-256 del lanzador y el host.

### Resultados del 20 de noviembre de 2026

Tres rondas alternadas en Linux 7.3.4-1-cachyos, con cuatro núcleos físicos de un Intel Core i7-9750H, seis segundos de estabilización y diez de muestreo. Pumpkin se compiló en `release` con Rust 1.100.0. Fabric Loader 0.20.1 se ejecutó con Temurin 25.0.5+8, 384 MiB de heap inicial y 1.200 MiB de máximo. Cada horno activo avanzó 204 ticks entre las dos lecturas, incluidos los comandos de cierre de la ventana. Cada pasada activa verificó 52.224 ticks de cocción. Las celdas muestran las medianas de las tres rondas.

| Motor | Hornos activos | Arranque (s) | RSS (MiB) | Pico RSS (MiB) | CPU (% de un núcleo) | MSPT | P50 (ms) | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Fabric | 0 | 8,811 | 689,9 | 689,9 | 1,4 | 0,20 | 0,10 | 0,20 | 0,30 |
| Fabric | 256 | 8,511 | 681,0 | 681,0 | 1,8 | 0,20 | 0,20 | 0,30 | 0,30 |
| Pumpkin Hybrid | 0 | 0,101 | 130,1 | 130,1 | 0,7 | 0,17 | 0,17 | 0,22 | 0,24 |
| Pumpkin Hybrid | 256 | 0,101 | 125,2 | 125,2 | 3,5 | 0,57 | 0,55 | 0,78 | 0,86 |

Con 256 hornos activos, Pumpkin usó un 81,6 % menos de memoria residente y cerca del doble de CPU. La mediana del incremento de CPU en las parejas control y carga fue de 2,8 puntos porcentuales de un núcleo en Pumpkin y 0,3 en Fabric. Los dos servidores se mantuvieron en el ritmo de 20 TPS durante este escenario. El banco mide el proceso completo. El coste de cada etapa del tick y la carga con jugadores quedan por aislar.

SHA-256 del host `fe77c8c864f0a1b124ba9cedf9c17595f5476d079da170fc2d441a6d0d64a695` y del lanzador `d6441ee6d59016d1d313027a37acfd09182610f89850e495b9ec4e774f6ed483`.

### Comparaciones de ingredientes sin asignaciones

El generador de Pumpkin compara el prefijo `minecraft:` y la clave del ítem por separado para los ingredientes directos y las listas de alternativas. El catálogo conserva su orden y las etiquetas se resuelven como antes. En una microprueba aislada de 10.000 comparaciones directas, un asignador instrumentado contó 20.000 asignaciones antes del cambio y cero después. [Parche del generador](experiments/java-recipe-ingredient-matching.patch)

La comparación usa los mismos parámetros de la prueba anterior y añade `--baseline-host /ruta/host-anterior`. Ambos binarios de Pumpkin usan copias idénticas de los mismos guardados, el mismo lanzador y SimpleJoinMessages en caché. Los dos módulos del plugin tienen el mismo SHA-256. Cada pasada activa verificó los mismos 204 ticks en cada horno. Las celdas muestran las medianas de tres rondas.

| Compilación de Pumpkin | Hornos activos | RSS (MiB) | CPU (% de un núcleo) | MSPT | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Anterior | 0 | 139,7 | 0,7 | 0,17 | 0,22 | 0,33 |
| Nueva | 0 | 130,4 | 0,8 | 0,17 | 0,22 | 0,27 |
| Anterior | 256 | 133,5 | 3,5 | 0,59 | 0,74 | 0,95 |
| Nueva | 256 | 125,6 | 1,1 | 0,22 | 0,27 | 0,30 |

Con los hornos activos, el CPU bajó un 69 % y el tiempo medio por tick un 63 %. La prueba cubre cocción sin jugadores. SHA-256 del host nuevo `792b3c8769bbd6bb3b0d40a55e2e0f1de544623fb0a7a7e4c54cb5ae175c4edb`.

## Instancia íntegra de Aria con un jugador

La instancia de Aria con Filament, Polymer y Fabric API y el plugin SimpleJoinMessages se midió con un cliente Java 26.3 conectado. El jugador entró en `level_0` por un `backrooms:enterance_block` y quedó quieto. Tras 20 s de estabilización se tomaron 30 muestras por segundo de la memoria residente y la CPU de todo el árbol de procesos del servidor, y después `tick query`. Pumpkin usó un host optimizado con LTO fina y 16 unidades de compilación, porque la LTO completa del perfil de publicación supera la memoria de este equipo al enlazar. Se midió una ejecución de cada caso, con semilla 20261119 y un mundo nuevo.

| Aria con un jugador en `level_0` | RSS (MiB) | CPU (% de un núcleo) | MSPT | P50 (ms) | P95 (ms) | P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Fabric 26.3 con Filament y Polymer | 1.072,9 | 11,4 | 2,30 | 2,3 | 2,7 | 3,0 |
| Pumpkin, primer arranque | 505,6 | 16,1 | 3,41 | 3,27 | 4,25 | 9,77 |
| Pumpkin, módulo AOT reutilizado | 532,3 | 16,1 | 3,40 | 3,37 | 4,05 | 4,77 |

Pumpkin usó la mitad de memoria que Fabric. En esta partida gastó más CPU y más tiempo por tick que Fabric. Con el host sin optimizar, el tiempo por tick fue de 21,6 ms, así que esta medida exige el host optimizado. Para separar el coste de Aria del coste del motor se repitió la medición en dos variantes, con el mismo jugador y el mismo host optimizado. La primera quitó del JAR de Aria la etiqueta `minecraft:tick`, así que sus funciones de tick no se ejecutan y el jugador queda en el Overworld. La segunda arrancó sin mods, solo con Fabric API.

| Jugador conectado | Pumpkin, MSPT | Fabric, MSPT | Pumpkin, RSS (MiB) | Fabric, RSS (MiB) |
| --- | ---: | ---: | ---: | ---: |
| Sin mods | 2,53 | 1,0 | 374,6 | 737,7 |
| Aria sin funciones de tick | 2,51 | 1,3 | 517,5 | 801,6 |
| Aria íntegra, en `level_0` | 3,40 | 2,30 | 532,3 | 1.072,9 |

El contenido de Aria no cuesta más en Pumpkin que en Fabric: sus dimensiones y su contenido no añaden tiempo medible al tick de Pumpkin, y sus funciones añaden unos 0,9 ms frente a 1,0 ms en Fabric. La diferencia de unos 1,5 ms por tick sin mods no venía del motor: Fabric corría con distancias de visión y simulación de 5 chunks, y Pumpkin con sus valores por defecto, 16 y 10. [Distancias iguales](#distancias-iguales)

### Dos jugadores, arranque y caché

Con dos clientes Java en `level_0`, medidos igual que con uno, Fabric usó 1.092,8 MiB, el 12,5 % de un núcleo y 2,6 ms por tick, con P95 de 3,4 ms y P99 de 10,5 ms. Pumpkin, con el host optimizado y el módulo AOT reutilizado, usó 608,6 MiB, el 18,6 % y 4,00 ms, con P95 de 4,40 ms y P99 de 4,76 ms. Pumpkin siguió necesitando un 44 % menos de memoria. Su tick medio fue más lento, y sus peores ticks más estables. Cada caso se midió una vez.

La instancia íntegra de Aria con SimpleJoinMessages estuvo lista en 14,8 s la primera vez, con el módulo compilado, y en 16,7 s y 14,3 s con el módulo reutilizado. Medido desde la primera línea del registro hasta `Done`, Fabric tardó entre 9 y 10 s, sin contar el arranque de la JVM antes de registrar. La caché AOT ocupó 15.379 bytes, porque Aria no contiene código Java y solo se compila el plugin. El coste de compilar y guardar la caché es despreciable en esta instancia, y el arranque de Pumpkin es más lento que el de Fabric.

### Tres rondas con un jugador

La medición con un jugador en `level_0` se repitió en tres rondas, alternando Fabric y Pumpkin, cada uno solo y con un límite de memoria. Pumpkin arrancó cada ronda en frío y después reabrió con el módulo AOT reutilizado.

| Aria con un jugador, tres rondas | RSS (MiB) | CPU (% de un núcleo) | MSPT (ms) |
| --- | --- | --- | --- |
| Fabric 26.3 | 1.082,4 a 1.153,5, media 1.127,2 | 10,3 a 14,6, media 11,9 | 2,2 a 2,3, media 2,23 |
| Pumpkin, módulo reutilizado | 503,0 a 539,6, media 527,0 | 15,9 a 16,1, media 16,0 | 3,27 a 3,39, media 3,31 |

Los valores de una sola ejecución se repiten: Pumpkin usa menos de la mitad de memoria, unos 4 puntos más de CPU y 1,1 ms más por tick. La variación de Pumpkin entre rondas es menor que la de Fabric.

### Distancias iguales

Las mediciones anteriores de esta sección no eran equivalentes. El `server.properties` de Fabric fija la distancia de visión y la de simulación en 5 chunks. Pumpkin arrancaba con sus valores por defecto: visión 16 y simulación 10. Así, Pumpkin hacía ticks aleatorios en 441 chunks frente a 121 y mantenía cargados 1.089 frente a 121. Un perfil por muestreo del hilo de tick sin mods, tomado con `eu-stack` porque `perf` no está instalado, situaba casi la mitad del tick en `Level::get_tick_data`, que elige los bloques de los ticks aleatorios.

El banco escribe ahora en `pumpkin.toml` `view_distance = 5` y `simulation_distance = 5` dentro de `[networking.java]`, los mismos valores que Fabric. Se repitieron las mediciones de Pumpkin con un jugador, el mismo host optimizado y un límite de memoria de 5 GiB. Las cifras de Fabric son las de las tablas anteriores.

| Un jugador, distancias 5 y 5 | Pumpkin, RSS (MiB) | Fabric, RSS (MiB) | Pumpkin, CPU (%) | Fabric, CPU (%) | Pumpkin, MSPT | Fabric, MSPT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Sin mods | 201,8 | 737,7 | 6,9 | 5,1 | 1,16 | 1,0 |
| Aria sin funciones de tick | 323,8 | 801,6 | 10,5 | 4,1 | 1,35 | 1,3 |
| Aria íntegra en `level_0`, tres rondas | 369,9 a 384,2, media 379,3 | 1.082,4 a 1.153,5, media 1.127,2 | 14,4 a 14,6, media 14,5 | 10,3 a 14,6, media 11,9 | 2,67 a 2,69, media 2,68 | 2,2 a 2,3, media 2,23 |

Las cifras de Pumpkin son las de la reapertura con el módulo AOT reutilizado. En las tres rondas, P95 quedó entre 3,09 y 3,24 ms y P99 entre 3,41 y 4,13 ms. En las aperturas en frío el MSPT fue de 2,69 a 2,74 ms.

Con las mismas distancias, Pumpkin usa entre un 60 % y un 73 % menos de memoria que Fabric. Sin mods y sin las funciones de Aria, su tick iguala al de Fabric. La diferencia que queda, unos 0,45 ms, la causan las funciones de tick de Aria: cuestan unos 1,3 ms en Pumpkin frente a 0,9 ms en Fabric. Pumpkin vuelve a analizar cada línea de una función cada vez que la ejecuta, mientras que Minecraft las analiza una sola vez al cargar el datapack. Pumpkin sigue usando más CPU que Fabric, que reparte el trabajo en menos hilos.

### Funciones analizadas una vez

El parche `vanilla-function-parse-cache` guarda las líneas analizadas de cada función que se ejecuta desde la consola, como hace Minecraft al cargar un datapack, y reutiliza esa cadena de contextos con la fuente de cada llamada. Las funciones de tick y de carga se ejecutan desde la consola. La entrada se descarta cuando cambia el despachador de comandos o el cuerpo de la función. Las líneas de macro, las que no se pueden analizar y los comandos desactivados se siguen analizando en cada ejecución, así que sus errores se notifican como antes. Las funciones que llama un jugador también se analizan en cada ejecución, porque sus permisos deciden qué comandos se aceptan.

Con el mismo banco de pruebas, el mismo jugador y las mismas distancias, se repitieron tres rondas de la instancia íntegra de Aria en `level_0`. En las seis ejecuciones el jugador llegó a `level_0` por el bloque de entrada.

| Aria íntegra, un jugador, tres rondas | RSS (MiB) | CPU (% de un núcleo) | MSPT (ms) | P95 (ms) | P99 (ms) |
| --- | --- | --- | --- | --- | --- |
| Fabric 26.3 | 1.082,4 a 1.153,5, media 1.127,2 | 10,3 a 14,6, media 11,9 | 2,2 a 2,3, media 2,23 | 2,6 a 3,0 | 2,9 a 12,0 |
| Pumpkin, análisis en cada ejecución | 369,9 a 384,2, media 379,3 | 14,4 a 14,6, media 14,5 | 2,67 a 2,69, media 2,68 | 3,09 a 3,24 | 3,41 a 4,13 |
| Pumpkin, funciones analizadas una vez | 378,9 a 380,7, media 379,5 | 12,7 a 13,4, media 13,1 | 1,94 a 2,01, media 1,97 | 2,35 a 2,54 | 2,78 a 2,99 |

Las cifras de Pumpkin son las de la reapertura con el módulo AOT reutilizado. En las aperturas en frío el MSPT fue de 1,90 a 2,00 ms. Con un jugador y la instancia íntegra de Aria, Pumpkin tarda ahora un 12 % menos por tick que Fabric y usa un 66 % menos de memoria. Sus P95 y P99 también son más bajos. Gasta algo más de CPU que Fabric.

Con dos clientes Java en `level_0` se repitieron tres rondas alternadas de cada servidor, con las mismas distancias, el mismo host y un límite de memoria por ejecución. En las nueve ejecuciones los dos jugadores siguieron conectados y llegaron a `level_0`.

| Aria íntegra, dos jugadores, tres rondas | RSS (MiB) | CPU (% de un núcleo) | MSPT (ms) | P95 (ms) | P99 (ms) |
| --- | --- | --- | --- | --- | --- |
| Fabric 26.3 | 1.066,0 a 1.097,0, media 1.085,3 | 12,0 a 12,5, media 12,3 | 2,4 a 2,6, media 2,53 | 2,9 a 3,4 | 3,2 a 10,5 |
| Pumpkin, módulo AOT reutilizado | 383,5 a 398,7, media 389,9 | 14,3 a 14,5, media 14,4 | 2,17 a 2,30, media 2,23 | 2,54 a 2,85 | 2,77 a 3,79 |

En las aperturas en frío Pumpkin tardó de 2,16 a 2,24 ms por tick. Con dos jugadores Pumpkin usa un 64 % menos de memoria que Fabric y tarda un 12 % menos por tick, con algo más de CPU. Las cifras de dos jugadores de la sección anterior se tomaron con distancias distintas y quedan sustituidas por estas.


## Pumpkin frente a Paper y NeoForge (02-12-2026)

`benchmarks/server_perf.py` arranca Paper 26.3 build 205, NeoForge 26.3.0.113 o Pumpkin con el host optimizado (`[profile.perf]`). Todos usan semilla 20261119, modo creativo y distancias de visión y simulación de 5. Mide arranque, RSS y CPU en reposo, y luego con un cliente Fabric 26.3 quieto, tras 20 s de asentamiento. Termina con `tick query`. `DIFFICULTY` elige `peaceful` (por defecto) o `normal`. Para Pumpkin la escribe como `default_difficulty` en `pumpkin.toml`. Pumpkin creaba todos los mundos en Normal y no aplicaba ese valor, así que un servidor «pacífico» simulaba monstruos. El host lo aplica ahora en cada arranque, como el servidor dedicado de vanilla con `server.properties` (ver más abajo). Escenarios:
- **Plugins**: BetterWarps, JoinMessage, TPSpawn, PuddingAPI y Missing Colors.
- **Mods**: Collective, FallingTree y Villager Names.

El cliente renderiza por software (llvmpipe), que abre un hilo por núcleo. Con prioridad normal le quita núcleos al servidor. Pumpkin reparte cada tick entre tantos hilos de simulación como CPUs, y un tick espera al hilo más lento. Por eso los picos le afectaban más que a Paper: P95 de 5,3 ms frente a 1,7 ms en pacífico. Las cifras siguientes se tomaron con el cliente a `nice 19` y `LP_NUM_THREADS=2`, que es justo para los tres servidores. Una ejecución por caso. MSPT, P50 y P95 en ms; CPU en % de un núcleo; RSS con el jugador, en MiB; arranque en s.

| Pacífico | MSPT | P50 | P95 | CPU | RSS | Arranque |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Paper | 1,3 | 1,2 | 1,7 | 9,9 | 1.229 | 10,7 |
| Pumpkin | 1,41 | 1,40 | 1,64 | 7,8 | 211 | 0,1 |
| NeoForge | 2,1 | 2,1 | 2,8 | 17,9 | 1.006 | 10,0 |
| Paper con plugins | 1,3 | 1,3 | 1,8 | 11,7 | 1.854 | 16,4 |
| Pumpkin con plugins | 1,29 | 1,27 | 1,52 | 7,8 | 221 | 0,1 |
| NeoForge con mods | 2,0 | 1,9 | 2,6 | 17,0 | 1.010 | 11,2 |
| Pumpkin con mods | 1,27 | 1,23 | 1,58 | 7,7 | 230 | 0,2 |

| Normal, con monstruos | MSPT | P50 | P95 | CPU | RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Paper | 2,0 | 1,8 | 2,6 | 9,9 | 1.250 |
| Pumpkin | 2,69 | 2,38 | 4,49 | 11,2 | 212 |
| NeoForge | 3,1 | 2,9 | 4,1 | 17,3 | 1.061 |
| Paper con plugins | 1,8 | 1,7 | 2,3 | 14,1 | 1.587 |
| Pumpkin con plugins | 2,61 | 2,43 | 3,68 | 10,9 | 225 |
| NeoForge con mods | 3,2 | 2,9 | 4,2 | 18,0 | 957 |
| Pumpkin con mods | 2,67 | 2,45 | 3,88 | 10,9 | 233 |

Resultados:
- **En pacífico.** Pumpkin iguala a Paper y es más rápido que NeoForge. Usa menos CPU, entre 5 y 8 veces menos memoria y arranca en 0,1 s.
- **Con monstruos.** Pumpkin tarda un 35 % más que Paper por tick, pero sigue por delante de NeoForge.
- **Plugins y mods compilados.** No añaden un coste medible al tick y suman de 10 a 20 MiB.
- **Ajuste del pool de simulación.** Restringir la afinidad del proceso reduce los hilos de simulación y la CPU, pero se descarta: el multihilo del motor se mantiene.

### Tiempo de cada tick

El plugin WASM `tests/fixtures/wasm-tick-recorder` escucha `ServerTickEndEvent` de la API de plugins de Pumpkin. Guarda la duración de cada tick y la escribe en el log cada 200 ticks. No toca el motor ni el host. `server_perf.py` lo carga con `TICKS=<.wasm>`, y `benchmarks/tick_times.py <measure.log>` da los percentiles y la posición de los ticks lentos (más del doble de la mediana) dentro del ciclo de 20 ticks.
- Sin jugadores, un tick tarda 0,2 ms. Con el jugador, el P50 sube a 1,3 ms en pacífico y a 2,4–2,8 ms en normal.
- Los ticks lentos se reparten por igual entre las 20 posiciones, así que no los causa una tarea periódica.
- Con el cliente a prioridad normal llegaban en rachas de ticks seguidos. Dentro del proceso no había competencia: en régimen estable, la generación de chunks y los hilos `Compute` estaban al 0 %. Con el cliente a `nice 19` los ticks lentos bajan en pacífico del 17,6 % (527 de 3.000) al 1,7 % (30 de 1.800).

### La IA de los monstruos

Un muestreo con `eu-stack` del hilo de simulación, en normal, situaba un 40 % del tiempo ocupado en una llamada al sistema dentro de `BorrowedGoal::drop` (`entity/ai/goal/goal_selector.rs`, upstream `a1867b33c`). Al devolver cada objetivo de IA llama a `Condvar::notify_all`, que en Linux hace siempre `futex_wake`, aunque no espere nadie. Se probó en local un contador `waiters` en `GoalSlot`, protegido por el mismo mutex: quien espera lo incrementa antes de `wait` y lo decrementa al despertar, y `drop` solo notifica si es mayor que cero. Comparación con el registro de ticks, dos rondas alternadas por caso:

| Pumpkin vanilla | Sin el cambio, MSPT | Con el contador, MSPT | Sin el cambio, P50 por tick | Con el contador, P50 por tick |
| --- | ---: | ---: | ---: | ---: |
| Normal | 2,69 y 2,87 | 2,26 y 2,33 | 2,32 y 2,42 | 2,09 y 2,00 |
| Pacífico | 1,41 y 1,38 | 1,36 y 1,30 | 1,26 y 1,22 | 1,30 y 1,21 |

Con monstruos el tick baja entre un 11 % y un 17 %; en pacífico no cambia. El cambio es de upstream y no se aplica en la serie de parches. Queda anotado en la [fila 13](ROADMAP.md) para proponerlo a Pumpkin o comprobar si una actualización lo resuelve.

### Asignador y perfil de compilación del host

El binario del host decide el asignador de memoria y el perfil de compilación de todo el servidor, Pumpkin incluido, sin tocar el motor. Se probaron dos cambios frente al host con el perfil `perf` (release, 256 unidades, sin LTO) y el asignador de glibc, con el mismo banco, el registro de ticks y dos rondas alternadas por caso. Media y P50 por tick en ms, RSS con el jugador en MiB.

| Pumpkin vanilla | Media en normal | P50 en normal | Media en pacífico | RSS |
| --- | ---: | ---: | ---: | ---: |
| glibc, `perf` | 2,64 y 2,87 | 2,45 y 2,54 | 1,38 y 1,42 | 225 |
| mimalloc, `perf` | 2,44 y 2,49 | 2,20 y 2,21 | 1,28 y 1,46 | 460 |
| glibc, `perf` | 2,53 y 2,71 | 2,39 y 2,38 | 1,46 y 1,33 | 225 |
| glibc, `perf-lto` | 2,53 y 2,43 | 2,29 y 2,19 | 1,43 y 1,52 | 225 |

Las dos primeras filas y las dos últimas son dos tandas distintas; cada una compara con su propia referencia.

- **mimalloc** (`--features mimalloc`) acorta el tick con monstruos un 10 %, pero duplica la memoria con un jugador: de 225 a 460 MiB, y de 110 a 140 MiB en reposo. Con `MIMALLOC_PURGE_DELAY=0` la memoria baja a 389 MiB, pero se pierde la ganancia (media de 2,81 ms). Sin páginas grandes ni reserva anticipada no baja (456 MiB). Como la memoria es la mayor ventaja de Pumpkin frente a los servidores Java, la opción existe pero queda desactivada.
- **LTO thin con 16 unidades** (`--profile perf-lto`) da como mucho un 4–8 % en el P50 con monstruos, dentro del ruido entre rondas, y nada en pacífico. No cambia la memoria. Tarda 35 minutos en compilar con un trabajo, frente a 10–12 del perfil `perf` incremental. El release de upstream usa LTO completo con una unidad, que no cabe en la máquina de 15 GiB.

### Dificultad por defecto

Pumpkin crea cada mundo en Normal y solo lee `default_difficulty` en su hub de gestión. El servidor dedicado de vanilla, en cambio, aplica la `difficulty` de `server.properties` en cada arranque (`forceDifficulty`), aunque `/difficulty` la haya cambiado. El host hace ahora lo mismo con `default_difficulty` justo después de construir el servidor (`force_difficulty` en `serve.rs`), sin parchear el motor. En hardcore no hace nada, porque Pumpkin ya fuerza Difícil y lo bloquea al cargar el mundo. El ticker ya está en marcha y escribe en el mismo `LevelData` (identificadores de mapa, comerciante ambulante), así que el cambio se hace con `rcu`, que reintenta si otro hilo escribió entre medias, en lugar de leer, clonar y guardar.

Con `default_difficulty = "Peaceful"` el `level.dat` queda en 0 y el P50 por tick es de 1,39 ms. Con `"Normal"` queda en 2 y el P50 es de 2,60 ms. Las dos cifras coinciden con las mediciones anteriores, que ponían la dificultad por consola.

### Prioridad de CPU en el despliegue

El paquete incluye `pumpkin-hybrid.service`, una unidad de systemd. El lanzador hace `exec` del host, así que el proceso principal del servicio es el host. Al parar el servicio, systemd le manda SIGTERM y el host guarda todas las dimensiones y termina con código 0, en menos de un segundo con este mundo. Con la entrada estándar en `/dev/null` sigue funcionando. Se comprobó con un servicio transitorio de usuario con las mismas opciones.

Antes de elegir sus opciones se midió qué protege el tick de otra carga en la misma máquina. Como carga se usó el cliente con render por software, que ocupa todos los núcleos. El cliente iba en su propio cgroup, con dos rondas en dificultad normal:

| Carga junto al servidor | Media por tick (ms) | P95 (ms) |
| --- | ---: | ---: |
| Cliente con prioridad normal y todos sus hilos | 3,60 a 3,83 | 8,5 a 8,7 |
| Servidor con `CPUWeight=1000` | 3,60 a 3,76 | 7,6 a 8,0 |
| Cliente a `nice 5` (la misma proporción que `Nice=-5` en el servidor) | 3,63 a 3,92 | 8,7 a 9,4 |
| Cliente a `nice 19` | 3,68 a 3,77 | 8,6 a 9,0 |
| Cliente con prioridad normal y 2 hilos de render (`LP_NUM_THREADS=2`) | 2,66 a 2,68 | 4,2 a 4,3 |

La prioridad no protege el tick, ni siquiera con la máxima diferencia. La carga lo frena porque ocupa todos los núcleos, incluido el hermano SMT de cada uno, y la caché y la memoria. No es una cuestión de reparto de tiempo de CPU. Lo que protege el tick es que la otra carga deje núcleos libres. La unidad mantiene `CPUWeight=1000`, que bajó los peores ticks de 36–58 ms a 22–24 ms y da prioridad al servidor cuando la máquina se satura. No incluye `Nice`, porque no cambió nada.

## Pumpkin oficial frente al host sin mods (26-12-2026)

Se compiló el `pumpkin` oficial de `554e72167`, sin parches, y se jugó en él la misma partida que en nuestro host sin mods. La semilla es `20261119`, la distancia de visión 16, y el límite de CPU 1,7 núcleos. Un cliente 26.3 de protocolo espera quieto unos 100 segundos y se teletransporta nueve veces, 300 bloques cada 52 segundos. Los dos binarios usan `opt-level=3`, 256 unidades y ningún LTO.

| Servidor | Jugador quieto (MiB) | Tras nueve viajes (MiB) | CPU (s) |
| --- | ---: | ---: | ---: |
| Oficial, mundo `.pump` | 336 | 496 | 182 |
| Oficial, mundo Anvil | 337 | 552 | 183 |
| Host, antes | 417 | 765 | 200 |
| Host, el asignador solo borra con un módulo cargado | 416 | 648 | 198 |
| Host, además con estados de 16 bits | 356 | 585 | 199 |
| Host, además sin consultar etiquetas inexistentes | 356 | 611 | 196 |

Cada fila es una sola partida. La CPU se repite con un margen de alrededor de un segundo. La memoria final varía unos 25 MiB entre partidas.

- **Borrado al liberar.** El recolector de los módulos lee toda la memoria del proceso, así que el asignador pone a cero lo que libera. Hacerlo sin módulos convertía en residentes páginas que nadie había usado y sustituía `realloc` por una copia. Ahora empieza al cargar el primer módulo (`general_runtime::COLLECTS`).
- **`wide-block-state-ids`.** Los estados de 32 bits cuestan unos 60 MiB en esta partida. Sigue desactivada por defecto. El host no compilaba sin ella por una conversión en `server_mixins/dispensers.rs`.
- **Etiquetas en ejecución.** El motor publicaba una lista vacía al leer los paquetes de datos, y cada consulta de etiqueta la recorría. `tag-lookup-fast-path.patch` solo mira los registros que tienen etiquetas.
- **Formato del mundo.** El host siempre guarda en Anvil. `.pump` guarda números de estado, que cambian con el conjunto de mods, y Anvil guarda nombres. Cuesta unos 56 MiB en el oficial.

Los 13 segundos de CPU que quedan no están explicados del todo. Una parte es deliberada: los acuíferos y las reglas de superficie siguen a vanilla donde el oficial se aparta. Otra es la integración de funciones pequeñas entre crates, que cambia sin LTO. Falta repetir la comparación con el perfil de publicación.

## Memoria con Cobblemon (27-12-2026)

Cobblemon crea objetos en cada tick que nada libera. El área permanente de su módulo se llenaba a los pocos minutos con un jugador conectado. Ahora se recorre cuando ha crecido 96 MiB, y lo que nada alcanza vuelve a usarse:

- Las raíces son toda la memoria escribible del proceso, los registros y las pilas, sin declararlas. Una palabra que parece un objeto lo retiene. Por eso las tablas del host que no deben retener guardan sus palabras invertidas.
- Los objetos no se mueven. Los huecos se reparten por tamaños. Con el servidor listo, los objetos pequeños usan los de 256 bytes en adelante.
- Un objeto del servidor vive mientras el módulo conserve su envoltorio, y con él lo que ese objeto guarde del módulo.
- `PUMPKIN_AOT_POISON=1` escribe basura en lo liberado. `PUMPKIN_AOT_TRACE_PATHS` dice qué camino retiene un tipo.

Partida de 20 minutos con un jugador que viaja, al terminar (perfil `perf`; tres partidas con los cambios):

| | Primera versión | 26-12 (cada 192 MiB) | Ahora (cada 96 MiB, plantillas ligeras) | Cada 32 MiB |
|---|---|---|---|---|
| Memoria del proceso al final | 1796–1917 MiB | 1134–1660, media 1384 MiB | 1086–1271, media 1169 MiB | 1006–1116, media 1050 MiB |
| Recogidas durante el juego | – | unas 13 | 28 | 96 |
| Pausa media | 0,62–0,88 s | 0,37 s | 0,42 s | 0,40 s |

Se usa 96 MiB: recoger cada 32 MiB ahorra unos 120 MiB, pero para el módulo tres veces más a menudo. La memoria se mide en los últimos minutos y cada columna es una sola partida, salvo la primera.

Lo que cambió:

- **Raíces en paralelo.** Entre dos y cuatro hilos leen la memoria del proceso mientras el módulo está parado.
- **Umbral al cargar.** El área se recorre cada 64 MiB hasta que el servidor está listo, y cada 96 MiB después.
- **Entidades descargadas.** Pumpkin suelta una entidad al descargar su chunk y el mod no se enteraba: sus recuerdos encadenaban Pokémon antiguos. `Entities.unloaded` la marca como descargada y borra sus recuerdos al final del tick.
- **`ResourceKey` única.** Como en Java. Antes la tabla de objetos del servidor llegaba a 393 000 sitios al preparar las apariciones; ahora son unos 50 000.
- **Huecos de la tabla.** Un sitio libre se marcaba igual que `Object::Inert`, y quien pedía el objeto inerte compartido podía quedarse con un sitio que después ocupaba otro objeto. Ahora tiene marca propia (`VACANT`). Con `PUMPKIN_AOT_TRACE`, leer uno escribe `STALE constant`.
- **Plantillas de estructuras.** El parche [`template-shared-states`](experiments/template-shared-states.patch) comparte cada estado entre los bloques de una plantilla: de unos 200 a unos 146 MB. [`template-shared-nbt`](experiments/template-shared-nbt.patch) comparte también los datos de sus entidades de bloque entre `palettes` y `blocks`.
- **Reservas de glibc.** Cuatro como máximo (`M_ARENA_MAX`).

El objetivo es menos de 1 GB. Lo que falta:

- El área acaba con unos 418 MiB en memoria y unos 199 vivos: los huecos de 128 bytes no se reutilizan durante el juego.
- La primera compilación de Cobblemon necesita unos 4 GB. Va en un proceso aparte, que termina antes de abrir el mundo.

### Recoger sin parar el servidor

El servidor ya no espera a que se busque lo que sobra. Se copia con `fork`, la copia busca y el servidor sigue:

1. **Copia.** Es la única parada larga: el sistema duplica las tablas de páginas.
2. **Segunda mirada.** Otro hilo pudo mover una palabra mientras se copiaba. La copia publica lo que cree muerto, un hilo del servidor vuelve a leer su memoria y lo que aún lleve ahí se conserva, con todo lo que alcanza.
3. **Devolver.** Los huecos vuelven en partes de unos 2 ms, separadas al menos 10 ms, también mientras otros hilos generan terreno.

Una palabra solo cuenta como referencia si apunta al comienzo exacto de un objeto. Mientras el servidor arranca, se espera a la copia: ahí importa más el espacio.

Los hilos de generación ceden el módulo al tick. Si este no deja un hueco, reciben un turno de 2 ms cuando llevan 25 ms esperando. Sin ese turno, colocar una gema llegó a tardar 76 s tras un teletransporte, y la recogida pendiente no podía avanzar.

Partida de 40 minutos con un jugador que viaja (perfil `perf`, una partida por columna):

| | Sin turnos | Con turnos |
|---|---|---|
| Memoria, media de los últimos 12 minutos | 1459 MiB | 1305 MiB |
| Área del módulo, al final | 2034 MiB reservados | 457 MiB reservados, 422 en memoria |
| Objetos vivos, al final | 187 MiB | 173 MiB |
| Colocar una gema, lo más lento | 75,9 s | 7,3 s |

Con turnos hubo 101 recogidas. Cada una hizo esperar 224 ms repartidos, 38 ms de media en la parada más larga y 62 ms como máximo; antes se paraba 0,42 s de una vez. La copia necesita memoria propia durante un segundo o dos, unos 200–480 MiB.

Ese turno se perdía si el tick encadenaba llamadas largas (8 ms): el hilo pasaba a esperar el módulo sin turno, y quien vuelve a pedirlo enseguida se lo lleva antes. Ahora solo lo toma sin turno si está libre. Lo prueba `a_low_priority_call_has_its_turn_among_many`.

Dos cosas más ya no se quedan en memoria:

- **Plantillas de estructuras:** el servidor guarda como mucho 500 000 bloques leídos (unos 28 MB). Al pasarse, vacía la caché y vuelve a leer lo que use (`template-cache-limit.patch`; sin la llamada `limit_blocks` no hay límite).
- **Índice del JAR del mod** (unos 24 MB): se cierra al terminar el arranque.

La misma partida de 40 minutos, una vez, dio 1267 MiB de media al final (antes 1305), 57 avisos de retraso (59) y 8,6 s en la gema más lenta (7,3 s). Con una sola partida, diferencias así pueden ser casualidad. El módulo estuvo ocupado unos 2550 s en total: ahí está el límite de rendimiento, no en la espera de los turnos.

**Terreno a medio generar.** Los chunks a medias que se leen del disco se guardaban desplegados, con un número por bloque. Ahora conservan sus paletas hasta que la generación los usa (`packed-proto-chunks.patch`). La memoria en uso fuera del área del módulo, contando también el límite de plantillas y el cierre del índice, bajó de 544 a 395 MB. La misma partida, una vez, dio 1228 MiB de media al final (antes 1267), 63 avisos de retraso (57) y 5,3 s en la gema más lenta (8,6 s), con el mismo tiempo de CPU (3714 s y 3658 s).

**jemalloc no compensa.** Con `narenas:4`, hilo de limpieza y un segundo de espera dio 1188 MiB, frente a 1149–1170 con glibc en el mismo minuto y con la misma CPU.

De los 1228 MiB, unos 410 son del área (180 vivos; el resto son sobre todo huecos pequeños, porque los objetos no se mueven), unos 620 del resto del proceso (470 en uso) y unos 185 de ficheros. Sigue por encima del objetivo de 1 GB y aún sube despacio durante la partida.

### Consultas del mod al servidor

Una partida con `PUMPKIN_AOT_PROFILE_SLOTS` cuenta cada consulta (los tiempos incluyen unos 0,17 µs de la propia medida):

| Consulta | Llamadas | Tiempo |
|---|---|---|
| `Holder.is(TagKey)` | 51,6 M | 58 s |
| `HostLevel.entities` | 9,7 M | 55 s |
| `Level.getBlockState` | 61,7 M | 46 s |
| `BlockState.is(TagKey)` | 66,6 M | 45 s |
| `Level.getFluidState` | 41,7 M | 38 s |
| `FluidState.is(TagKey)` | 77,7 M | 34 s |
| `IdMap.getIdOrThrow` | 36 379 | 27 s |

- `getIdOrThrow` volvía a leer la tabla de registros de 1.21.1 en cada llamada; ahora se lee una vez.
- La pertenencia de un estado, un fluido o un bioma a una etiqueta se recuerda por hilo (`TagAnswer`) desde que el servidor arranca: una recarga solo cambia las etiquetas de ítems.
- `equals` compara identificadores, claves y entidades sin escribir su texto.
- `ItemStack.copy`, `Component.empty`, `Identifier.getPath` y las consultas de entidades, choques y fluidos no recorren las etapas.

La misma partida, una vez: 49 avisos de retraso (antes 63), 3576 s de CPU (3714), 4,7 s en la gema más lenta (5,3 s) y 1290 MiB de media al final (1228). La comparación con el servidor Fabric real está en [CONTINUAR.md](CONTINUAR.md#comparación-con-el-servidor-fabric-real).

Desde esta fecha los perfiles `iter` y `perf` no usan ThinLTO entre unidades (compilar tras un cambio baja de 645 a 67 s). Sus tiempos de CPU no se comparan con los anteriores; los perfiles de publicación no cambian.

La recolección solo existe en Linux x86-64.

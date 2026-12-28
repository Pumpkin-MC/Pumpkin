# Seguir el desarrollo en otro ordenador

Estado al 28-12-2026, rama `feature/multiversion`. Objetivo en curso: Cobblemon 1.8.4 (Fabric 1.21.1) en una instancia 1.21.1 de Pumpkin, comprobado contra el servidor Fabric real, con el mejor rendimiento posible y menos de 1 GB de memoria.

## Dónde está cada cosa

| Qué | Dónde |
|---|---|
| Compilador, host, parches del motor | `pumpkin-hybrid-compat/`, en git |
| Versiones por instancia y lo que sirve cada una | [VERSIONS.md](VERSIONS.md) |
| Compilador AOT | [AOT.md](AOT.md) |
| Medidas de memoria y rendimiento | [PERFORMANCE.md](PERFORMANCE.md) |
| Jugador automático, escenarios y guiones de medida | [`tools/cobblemon-lab`](../../tools/cobblemon-lab), en git |
| Motor parcheado | No está en git: sale de los 228 parches con `tools/cobblemon-lab/motor.sh` |
| JAR de mods, de Minecraft, Java y Rust | No se pueden subir (licencias, tamaño): ver abajo |

## Preparar el ordenador nuevo

Hace falta Linux x86-64 con systemd, `rsync`, Python 3, un compilador de C y unos 16 GB de RAM (la primera compilación de Cobblemon usa unos 4 GB, y el host de Pumpkin hasta 11).

1. Clonar y cambiar de rama:

   ```bash
   git clone -b feature/multiversion https://github.com/brunoulis/Pumpkin-Hybrid.git
   ```

2. Elegir un directorio LOCAL y poner en él lo que no está en git:

   | Ruta en LOCAL | Qué es |
   |---|---|
   | `cargo/`, `rustup/` | Rust 1.100.0 (`CARGO_HOME`, `RUSTUP_HOME`) |
   | `java25/` | JDK 25 |
   | `claude-cobblemon/mods/` | `Cobblemon-fabric-1.8.4+1.21.1.jar` (SHA-256 `77c4866b…3978`) y `fabric-api-0.116.17+1.21.1.jar` (`79ac44b4…e800`) |
   | `claude-versions/1.21.1/` | `server.jar` oficial y los informes de su generador: `python3 tools/version_diff.py generate 1.21.1 LOCAL/claude-versions/1.21.1`. El jugador automático lee de ahí los números de los paquetes |
   | `game/libraries/` | Clases de Minecraft 1.21.1 con nombres y sus bibliotecas. Solo para recompilar los modelos Java (`dfu/codecs.sh`): las clases ya compiladas están en git |
   | `claude-mv/java21-dl/jre/` | JRE 21 (Temurin), solo para el servidor Fabric real |

   Los demás directorios `claude-*.work`, `claude-*.trial` y `claude-row11` son las entradas de las regresiones con otros mods (`full-regress.sh`, `dfu/fila10.sh`). Lo más rápido es copiarlos del ordenador anterior.

3. Instalar el laboratorio y crear el motor (el segundo paso dice qué generar después):

   ```bash
   bash pumpkin-hybrid-compat/tools/cobblemon-lab/instalar.sh LOCAL
   ```

   ```bash
   bash pumpkin-hybrid-compat/tools/cobblemon-lab/motor.sh LOCAL/claude-mv
   ```

El instalador devuelve los guiones idénticos a los usados y el motor sale igual que el usado, salvo cinco archivos que genera `pumpkin-codegen`. No se ha probado el proceso entero en una máquina limpia.

## Trabajar

Desde `LOCAL/claude-mv`:

| Orden | Qué hace |
|---|---|
| `bash dfu/validar.sh` | Todo lo que se pasa antes de dar algo por bueno: pruebas, 13 escenarios y regresiones. Casi 2 horas |
| `bash dfu/partida.sh NOMBRE` | Pruebas, compilación `perf` y partida de 60 minutos. `ANTES=OTRO` compara la memoria |
| `SLOTS=1 SOLO=1 E=larga T=3800 W=6000 bash dfu/variantes.sh NOMBRE` | Solo la partida, con llamadas y tiempo de cada consulta (`SLOT` al final del registro) |
| `bash dfu/uno.sh ESCENARIO` | Un escenario (`bot-ESCENARIO.args`) |
| `bash dfu/real.sh ESCENARIO` | El mismo escenario en el servidor Fabric real |
| `bash dfu/codecs.sh` | Recompila los modelos Java. Sus `.class` están ignorados: `git add -f` |

Reglas aprendidas:

- Un solo proceso pesado a la vez, siempre bajo un límite de cgroup (`systemd-run … MemoryMax`) y con `heatguard.sh`. El ordenador anterior se reinició el 28-12 durante la partida del servidor real; no se sabe la causa.
- No consultar `sensors` ni `smartctl` en bucle: colgaba el disco NVMe de aquel ordenador.
- No editar `wt`, `Pumpkin/` ni un guion mientras se usan.
- `MAL … UnicodeDecodeError` es del lector del jugador automático, no del servidor. En los escenarios hay que leer los efectos: el guion no da un veredicto.
- Cambiar `general_runtime.c`, el generador de código o los modelos obliga a recompilar Cobblemon (unos 4 GB).
- Los cambios al motor van en un parche propio de `docs/hybrid/experiments` y además en `tools/build-content-host.sh`.
- El estado compartido del host solo se toca con el cerrojo del módulo.

## Qué funciona

Última validación completa (28-12, `5366dda55`): 192 pruebas del compilador, 95 del host, 13 escenarios de Cobblemon sin consultas rechazadas y todas las regresiones de otros mods en su resultado de siempre.

El último commit, el de los atajos de consultas, tiene pasadas las pruebas (192 y 97) y una partida de 60 minutos sin fallos. **Le falta `dfu/validar.sh`.**

## Comparación con el servidor Fabric real

Fabric Loader 0.20.1, Java 21, `-Xmx3G`, mismos mods, semilla, distancia 16 y límites. La partida larga se cortó a los 24 minutos porque se reinició el ordenador; una partida de cada:

| A los 24 minutos | Fabric real | Pumpkin |
|---|---|---|
| Memoria | 2123 MiB | 1316 MiB |
| Avisos de retraso | 18 (83,5 s de atraso) | 2 (4,0 s) |
| CPU desde que entra el jugador | 697 s | 1606 s |

Pumpkin se retrasa menos y usa menos memoria, pero gasta 2,3 veces más CPU. La memoria de Java depende de su `-Xmx`, y no se ha contado cuántos Pokémon hubo en cada uno.

Al entrar, los recuentos de 12 registros y la lista de canales coinciden. **Diferencia:** el real sincroniza también `minecraft:command_argument_type` (69 entradas, 15 de los mods) y Pumpkin no. Que cada número coincida no está comprobado: `bot.py` guarda los del real y los nuestros en `dfu/registros-PUERTO.json` (25631 y 25621).

## Lo que falta

1. Pasar `dfu/validar.sh` al último commit.
2. Repetir la partida larga en el servidor real y pasar allí los demás escenarios; corregir cada diferencia.
3. Sincronizar `command_argument_type`.
4. CPU. El hilo del tick usa un núcleo entero. El 45 % es mover Pokémon (`Mob.aiStep`, `Brain.tick`, `travel`). Las consultas más caras están en `PERFORMANCE.md`. La búsqueda por nombre (`serve_stages`) se evita con la lista `Hot` de `server_mixins.rs`.
5. Memoria por debajo de 1 GB (ahora 1,2–1,3). Los objetos vivos suben de 157 a unos 215 MiB en una partida: falta saber si es una fuga o el mundo visitado. Los huecos entre objetos ocupan unos 140 MiB.
6. Tirones: `ServerPlayerMixin.tickSpawner` (hasta 1,1 s) y la recarga inicial (unos 31 s con el módulo ocupado).
7. API sin servir: `LevelTicks.hasScheduledTick(BlockPos,Object)`, `ClientboundTakeItemEntityPacket.<init>(III)`, `LootParams.Builder.getOptionalParameter(BLOCK_ENTITY/THIS_ENTITY)`, atar un Pokémon con rienda, enfado al romper una colmena con Pokémon, pantalla del monitor de fósiles, ajustes del libro de recetas al reiniciar, `/reload` vacía los grupos dinámicos.
8. Sin probar: barca con cofre, dos jinetes, salir montado, consumo de cebo, pesca de objetos, MT aprendidas, intercambio entre dos jugadores reales, JAR NeoForge de Cobblemon.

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

### Frontend general de métodos primitivos

`aot-general-compile <jar> <dir> [bibliotecas…]` compila con Cranelift todos los métodos estáticos de un JAR cuyos parámetros y resultado son primitivos Java y cuyo cuerpo se limita a lo siguiente:

- constantes, locales e `iinc`, y aritmética de `int`, `long`, `float` y `double`;
- conversiones, comparaciones `lcmp`/`fcmp`/`dcmp`, saltos y bucles, con valores en la pila entre bloques;
- `tableswitch`, `lookupswitch`, `pop`, `dup`, `dup2` y `swap`;
- llamadas a métodos compilados de la misma clase o de otra clase del JAR sin `<clinit>` (así no se salta ninguna inicialización de Java), y a `Math.abs`, `min`, `max`, `floorDiv`, `floorMod` y `sqrt`.

La pila de cada bloque se tipa por interpretación abstracta. La semántica es la de Java:

- la división entera por cero lanza `ArithmeticException` y `MIN / -1` da la vuelta;
- los desplazamientos enmascaran la cuenta y las conversiones a entero saturan, con NaN a 0;
- `fcmpl`/`fcmpg` ordenan NaN como la JVM y `%` en coma flotante es `fmod`.

Los métodos recursivos (los de un ciclo del grafo de llamadas) se compilan tras una función que cuenta la profundidad: pasados 512 niveles devuelve el estado 11 en lugar de arriesgar la pila nativa, porque un desbordamiento nativo no sería el `StackOverflowError` de Java. Se rechaza todo lo que no está en el perfil, con la causa contada por tipo. Cada método se exporta como `fn(args: *const i64, out: *mut i64) -> i32`, con bits Java crudos y estado 0 o 1 (excepción). `aot-general-run <dir> <casos>` lo ejecuta sin JVM.

La referencia diferencial está en `benchmarks/general_aot`:

- `cases.py` genera 48 casos por método, con valores límite (0, ±1, MIN, MAX, ±0.0, NaN, ±∞, subnormales) y aleatorios con semilla 2611;
- `Oracle.java` los ejecuta con `MethodHandle` en Temurin 25 sobre las clases originales;
- `compare.py` compara los bits del resultado y trata como iguales las cargas de NaN, que la JLS no fija.

Resultados de una ejecución:

| JAR | Compilados | Ejecutados por la JVM | Iguales |
| --- | --- | --- | --- |
| Minecraft server 26.3 | 450 | 399 (18 690 casos) | 399 |
| CommandWhitelist 2.13.1 | 18 | 18 | 18 |
| Chunky 1.5.66 | 7 | 7 | 7 |
| Create 6.0.10 | 7 | 1 | 1 |
| Tech Reborn 6.2.1 | 4 | 2 | 2 |
| LuckPerms 5.5.71 | 12 | 12 | 12 |

#### Objetos de clases simples

El frontend también compila objetos de las clases simples del JAR. Una clase simple extiende `Object` u otra clase simple, puede ser abstracta y solo tiene campos de instancia primitivos o de otras clases simples. Admite:

- `new`, constructores, métodos de instancia y estáticos con estos objetos;
- `getfield`/`putfield`, que estrecha `byte`, `char`, `short` y `boolean` como la JVM;
- `aload`/`astore`, `aconst_null`, `ifnull`/`ifnonnull`, `if_acmp*` y `areturn`;
- `return` en métodos `void`.

También hay arrays de primitivos, de clases simples y de arrays de ellos: `newarray`, `anewarray`, `arraylength` y las cargas y almacenamientos de cada tipo, con su cabecera (longitud y tipo de elemento) en el mismo área. Se comprueban, como en la JVM:

- el nulo (`NullPointerException`);
- el índice (`ArrayIndexOutOfBoundsException`, estado 5);
- el tamaño negativo (`NegativeArraySizeException`, estado 4).

`bastore` guarda solo el bit bajo en un array `boolean`.

Cada objeto empieza con 8 bytes con el identificador de su clase, y los campos heredados conservan el desplazamiento de la superclase. `invokevirtual` busca, para cada clase concreta que puede recibir la llamada, el método que Java elegiría, subiendo por las superclases. Si todas eligen el mismo método, o el método es privado, la llamada es directa. Si no, un `switch` sobre el identificador elige el método. `invokespecial` (constructores, `super.m()`) se resuelve desde la clase nombrada, sin despacho. `instanceof` y `checkcast` comparan el identificador con los de la clase y sus subclases; un `checkcast` fallido da el estado 7 (`ClassCastException`).

Las interfaces y `Object` también son tipos de referencia, del JAR o de fuera (como `java/util/function/Consumer`), porque todo objeto lo crea código compilado. `invokeinterface` despacha igual que `invokevirtual`, sobre las clases concretas que implementan la interfaz por sus superclases o superinterfaces. Si ninguna clase de la cadena declara el método, se usa el método `default` de sus interfaces. Si lo declaran varias, la llamada se rechaza en vez de elegir. Se compilan también los métodos privados de interfaz e `Interfaz.super.m()`. Una interfaz con `<clinit>` queda fuera, porque el primer uso de sus métodos `default` la inicializaría. Cada sitio `invokedynamic` de `LambdaMetafactory.metafactory` es una clase sintética:

- sus campos guardan los valores capturados;
- implementa la interfaz;
- su método llama al destino con esos valores y luego con sus argumentos.

El destino puede ser un método estático del JAR, un cuerpo privado que captura `this` o `Integer` o `Long` `sum`, `max` y `min`, que se traducen en el sitio. El método sintético existe mientras su destino se compila. Como `LambdaMetafactory`, convierte según el tipo instanciado del sitio: desempaqueta un argumento de referencia para un parámetro primitivo (`null` da `NullPointerException` y otra clase `ClassCastException`) y empaqueta con `valueOf` un resultado primitivo, así que la caché de las cajas se aplica. `map.merge(k, 1, Integer::sum)` o `Function<Integer, Integer> f = Clase::doble` compilan así. Otras conversiones (ensanchamientos, `void` a valor) quedan fuera. `References.java` prueba `Integer::sum` como `BinaryOperator<Integer>`, un método propio como `Function` y como `Supplier<Long>`, la identidad de los resultados en caché y el desempaquetado de `null`. La cabecera de un array guarda su etiqueta más uno, para que nunca coincida con el identificador de una clase. `dup_x1`, `dup_x2` y `dup2_x1` se admiten. Las formas de `pop2`, `dup2`, `dup_x2` y `dup2_x1` cuya forma depende de la categoría de una referencia se rechazan, porque las referencias comparten 64 bits con `long` y `double`. La forma de `pop2`, `dup2` y `dup2_x1` depende solo del valor de arriba, así que una referencia debajo de un entero se admite: es el `dup2` de `a[i]++` y `a[i] += x`. Los puntos de entrada reciben y devuelven primitivos, y solo `<clinit>` guarda objetos en campos estáticos (ver abajo). Así ningún objeto del área de una llamada sobrevive a ella: cada llamada exportada reserva un área de 1 MiB con `calloc`, la usa por desplazamiento y la libera al volver. Una referencia nula en un acceso o una llamada da el estado 2 (`NullPointerException`). Si los objetos de una llamada no caben en el área, el estado 3 marca el caso como fuera del frontend.

`tests/fixtures/general-aot-objects` reúne puntos, una lista enlazada, campos estrechados, comparación de referencias, un acceso nulo y una lista mayor que el área. Ahora incluye también arrays de cada tipo, matrices, arrays de objetos y sus excepciones. Compilado con `javac --release 25`, sus 15 métodos coinciden con la JVM en los 702 casos comparados, 110 de ellos excepciones; 20 casos se descartan por no caber en el área. La prueba `runs_plain_objects_in_the_call_arena_like_java`, con `PUMPKIN_AOT_OBJECTS_JAR`, lo comprueba enlazado. En Minecraft el resultado no cambia (353 compilados y 307 iguales), porque sus clases con objetos tienen superclases o `<clinit>`.

#### Listas

`java.util.ArrayList` es un objeto `[id, Object[], tamaño, modCount]` que se usa desde la clase o desde `List`, `Collection` e `Iterable`. Su iterador comprueba `modCount` como el de la JDK. Se compilan:

- `new ArrayList()` y `new ArrayList(n)`, con `IllegalArgumentException` si `n` es negativo;
- `add`, `get`, `set`, `remove(int)` con `IndexOutOfBoundsException` (estado 12), `size`, `isEmpty` y `clear`;
- `iterator`, `hasNext` y `next`, con `NoSuchElementException` (estado 13) al agotarse y `ConcurrentModificationException` (estado 14) si la lista cambia durante el recorrido.

La capacidad crece a `max(necesaria, 1,5 × actual, 10)` copiando en el área de la llamada, y no es observable. Cuando clases del JAR (o lambdas) implementan también `Iterable`, `Iterator`, `List`, `Collection`, `Set` o `Map`, una llamada por esa interfaz elige en tiempo de ejecución por el identificador de clase: las clases de la JDK que reproduce el frontend van a su código y cualquier otra al método compilado de su clase, a través de una función por método que da el estado 11 si falta. Antes, una sola clase así dejaba fuera todas las llamadas por esas interfaces en el JAR entero. `OwnIterables.java` prueba un `Iterable` y un `Iterator` propios, un `Iterable` lambda y una variable que guarda tanto una lista de la JDK como una propia: los 214 métodos comparados del fixture coinciden con la JVM en 10 005 casos. Si alguna lo hace, la llamada se rechaza. Un campo estático puede guardar una lista: sus cambios pasan por la barrera de escritura. `contains`, `indexOf` y `remove(Object)` comparan con `equals` sobre el objeto buscado, como `ArrayList.indexOf`, y con `==` si es `null`. Faltan `Iterator.remove`, `HashMap` y el resto de colecciones.

`List.of`, `Arrays.asList` y `Collections.emptyList()` crean las listas de la JDK con la disposición de `ArrayList`, cada una con su clase y sus reglas: `ImmutableCollections$List12` (`List.of` con uno o dos elementos), `ImmutableCollections$ListN` (con cero o tres o más, también la forma de array, que copia), `Arrays$ArrayList` (sobre el propio array, así que `set` y el array se ven mutuamente) y `Collections$EmptyList`. Las de `List.of` rechazan elementos nulos y búsquedas de `null` (`NullPointerException`) y todo cambio (`UnsupportedOperationException`, estado 15). `Arrays.asList` admite `set` pero no cambia de tamaño. `clear` y `remove(Object)` de `Arrays.asList` y `emptyList` solo fallan cuando hay algo que quitar, como en `AbstractList`. Un índice fuera de rango da `IndexOutOfBoundsException` en `List12` y `emptyList` y `ArrayIndexOutOfBoundsException` en `ListN` y `Arrays.asList`, como en la JDK. `instanceof ArrayList` es falso para ellas. `ListsOf.java` prueba cada regla: los 173 métodos comparados del fixture coinciden con la JVM en 8 044 casos. `Set.of` y `Map.of` siguen fuera, porque la JDK recorre su contenido en un orden que cambia en cada arranque (`SALT`). `Collections.emptyList()` crea una lista nueva en cada llamada, mientras que la JDK devuelve siempre la misma.

`java.util.Random` es `[id, semilla, nextNextGaussian, haveNextNextGaussian]` y su generador congruencial de 48 bits, que fija su especificación, vive en el runtime de C (`pumpkin_random_op`). Se compilan `new Random(long)`, `new Random()` (semilla de un contador y `CLOCK_MONOTONIC`, como `seedUniquifier ^ nanoTime`), `setSeed`, `nextInt()`, `nextInt(int)` y `nextInt(int, int)` con `IllegalArgumentException`, `nextLong`, `nextDouble`, `nextFloat`, `nextBoolean` y `nextGaussian` (el método polar con `StrictMath.log` de fdlibm y la raíz IEEE). Solo tiene campos primitivos, así que un campo estático puede guardarlo. Las subclases de `Random` quedan fuera. `Randoms.java` compara secuencias con semilla, cotas potencia de dos y no, rangos que desbordan `int`, `setSeed` tras un `nextGaussian` y los errores: los 203 métodos comparados del fixture coinciden con la JVM en 9 467 casos.

`java.lang.Class` es una tabla en los datos del módulo con un objeto `[id de Class, id de clase]` por clase, así que `getClass()` y `Foo.class` (`ldc`) dan el mismo objeto y `==` se cumple como en Java. `getName` y `getSimpleName` devuelven literales: el nombre binario con puntos y el nombre simple del atributo `InnerClasses` (vacío para una clase anónima). Los nodos de mapa, las vistas, los iteradores y las envolturas del servidor representan varias clases de la JDK o ninguna, así que su `getClass()` da el estado 11. Las lambdas tienen identidad pero no nombre, porque la JVM las nombra con clases ocultas, y un array da también el estado 11. `Classes.java` prueba un `equals` con `getClass()`, los nombres de clases propias, anidadas, anónimas y de la JDK (`ArrayList`, `List12`, `Arrays$ArrayList`, `StringBuilder`) y los literales de clase: los 210 métodos comparados del fixture coinciden con la JVM en 9 812 casos.

`Throwable.getCause` devuelve la causa (nula si no se dio) y `addSuppressed` comprueba su argumento como la JDK: la propia excepción da `IllegalArgumentException` y `null` da `NullPointerException`. No guarda la lista, porque ningún método compilado lee `getSuppressed`. Con eso compila `try`-with-resources, que llama a `addSuppressed` cuando `close` falla tras otra excepción. `List.getFirst` y `getLast` dan `NoSuchElementException` con una lista vacía. `Resources.java` prueba un `try`-with-resources con un `close` que falla, cadenas de causas, la autosupresión, `getFirst`/`getLast` y `a[i]++`: los 220 métodos comparados del fixture coinciden con la JVM en 10 291 casos.

#### Mapas

`java.util.HashMap`, desde la clase o desde `Map`, reproduce la tabla de la JDK, y por eso se recorre en el mismo orden:

- el *hash* repartido `h ^ (h >>> 16)`, con 0 para `null`;
- una tabla de potencia de dos que se crea en el primer `put`, con 16 posiciones o con `tableSizeFor` de la capacidad pedida (`IllegalArgumentException` si es negativa);
- el redimensionado al pasar de tres cuartos, con el umbral calculado como la JDK;
- cada cubeta repartida en orden entre su índice y el índice más la capacidad antigua;
- los nodos nuevos al final de su cubeta;
- `clear`, que conserva la capacidad.

Una cubeta que llega a 8 nodos en una tabla de menos de 64 posiciones redimensiona la tabla, como la JDK. A partir de 64, la JDK la convierte en árbol y su orden cambia, así que ese caso da el estado 11.

Se compilan `put`, `get`, `getOrDefault`, `containsKey`, `containsValue`, `remove`, `size`, `isEmpty`, `clear`, `keySet`, `values` y `entrySet`. Las claves se comparan con el `hashCode` y el `equals` de cualquier objeto. Las vistas son objetos vivos sobre el mapa con `iterator`, `size`, `isEmpty` y `contains` (de claves y valores). Su iterador recorre una instantánea en orden de tabla, pero comprueba el `modCount` del mapa como el de la JDK (`ConcurrentModificationException`). Las entradas son los propios nodos, así que `setValue` escribe en el mapa. Como `Collection` e `Iterable` tienen ahora dos implementaciones, la lista y las vistas, sus llamadas eligen por el identificador de clase en tiempo de ejecución. `java.util.HashSet` es un mapa con la misma disposición cuyas claves son los elementos, como en la JDK, así que se recorre en el mismo orden. Actúa como la vista de claves de sí mismo: `add`, `remove`, `contains`, `size`, `isEmpty`, `clear` e `iterator` van a las funciones del mapa. Desde `Set`, `Collection` o `Iterable`, la llamada elige en tiempo de ejecución entre la lista, el conjunto y las vistas. `add` en una vista da `UnsupportedOperationException` (estado 15), como en Java. `remove` en `keySet()` quita la clave del mapa y devuelve `true` aunque su valor sea `null`. `remove` en las vistas de valores o de entradas queda fuera. `Iterator.remove` funciona como en la JDK, una vez por cada `next`. Antes de `next` o una segunda vez da `IllegalStateException` (estado 16). Después comprueba `modCount` y quita el elemento: de la lista, haciendo retroceder el cursor, o del mapa, por la clave del nodo. Para eso, la instantánea de un iterador de mapa guarda los nodos y `next` devuelve su clave, su valor o el propio nodo según la vista. `LinkedHashMap` y `LinkedHashSet` son el mismo mapa y el mismo conjunto, con los nodos enlazados en orden de inserción, como en la JDK. Cada nodo guarda su anterior y su siguiente, y el mapa su primero, su último y una marca que ponen sus constructores. Insertar añade al final, `remove` desenlaza, `clear` vacía la lista, y la instantánea de los iteradores sigue la lista en lugar de la tabla. Volver a poner una clave conserva su sitio. Extienden `HashMap` y `HashSet`, así que `instanceof HashMap` se cumple. `new LinkedHashMap<>(n, factor, true)` ordena por acceso, como `afterNodeAccess`: `get`, `getOrDefault` y `put` de una clave presente mueven su nodo al final y cuentan como modificación (así, leer mientras se recorre da `ConcurrentModificationException`), salvo que ya sea el último. Los constructores con factor de carga (`HashMap(int, float)` y los de `HashSet` y `LinkedHash*`) lo guardan y el umbral es `(int) (capacidad × factor)` en `float`, o `Integer.MAX_VALUE` desde 2^30, como en `resize`. Un factor menor o igual que cero o NaN da `IllegalArgumentException`. `Lru.java` prueba una caché en orden de acceso, la lectura durante un recorrido, factores de 0,5, 0,9 y 2,0 y un factor inválido. Los 115 métodos comparados del fixture coinciden con la JVM en 5 450 casos. `putIfAbsent` es el mismo `putVal` con `onlyIfAbsent`: conserva un valor presente y sustituye uno nulo, sin cambiar dónde va el nodo ni `modCount`. `computeIfAbsent`, `computeIfPresent`, `compute` y `merge` siguen el código de la JDK: la tabla crece antes si `size > threshold`, el nodo nuevo va a la cabeza de su cubo (o al final del orden enlazado), la función no puede cambiar `modCount` (`ConcurrentModificationException`), un resultado `null` quita la clave y una función o un valor de `merge` nulos dan `NullPointerException`. La función se llama con una función de interfaz genérica que elige por el identificador de clase entre las clases que implementan `Function` o `BiFunction`, lambdas incluidas. Las lambdas se tipan cuando ya están registradas las cajas y las colecciones de la JDK, así que sus cuerpos pueden recibir `Integer`, `List` o `Map`. `Computes.java` prueba un contador con `merge`, grupos con `computeIfAbsent`, las cuatro operaciones con resultados nulos y no nulos, sus valores devueltos, una función que modifica el mapa, un valor nulo y una tabla que crece. Los 128 métodos comparados del fixture coinciden con la JVM en 6 075 casos.

`java.util.TreeMap` es un árbol rojinegro con la disposición del mapa: la raíz en el sitio de la tabla, el comparador en el del umbral y la marca 3 en la de enlazado. Sus nodos son los del mapa hash, con el color en lugar del hash y los hijos y el padre en los enlaces. Así las vistas, sus iteradores, `Map.Entry` y `toString` son los mismos. El árbol vive en el runtime de C (`general_runtime.c`) con el algoritmo de la JDK: inserción y borrado con sus reequilibrados, y un nodo con dos hijos que, al borrarse, toma la clave y el valor de su sucesor. El iterador sigue entonces desde ese nodo, como `PrivateEntryIterator`. Cada función de mapa elige en tiempo de ejecución entre la tabla y el árbol, así que una variable `Map` puede ser cualquiera de los dos. El árbol compara con una función del módulo: el comparador (`Comparator.compare` de cualquier clase o lambda que lo implemente) o el orden natural de `Integer`, `Long`, `Short`, `Byte`, `Character`, `Boolean`, `String` y las clases del JAR que implementan `Comparable`. Una clave nula en orden natural da `NullPointerException`, y una caja o cadena comparada con otra clase `ClassCastException`. Se compilan los constructores sin argumentos y con comparador, `put`, `putIfAbsent`, `get`, `getOrDefault`, `containsKey`, `containsValue`, `remove`, `size`, `isEmpty`, `clear`, las tres vistas, `firstKey`, `lastKey` (`NoSuchElementException` si está vacío), `ceilingKey`, `higherKey`, `floorKey` y `lowerKey`, también desde `SortedMap` y `NavigableMap`. Los `compute*` y `merge` de un árbol dan `UNSUPPORTED`, igual que `Float` y `Double` como claves. `Trees.java` prueba el orden con claves enteras, cadenas, un comparador lambda y una clase `Comparable`, 64 claves con borrados, la navegación, `Iterator.remove` con `setValue`, y los tres errores. Los 144 métodos comparados del fixture coinciden con la JVM en 6 846 casos.

`Linked.java` prueba el orden tras varios redimensionados, una clave puesta de nuevo, quitar y volver a poner, `clear`, `Iterator.remove` y un `LinkedHashSet`, con una variable `Map` que es a veces `HashMap` y a veces `LinkedHashMap`. Los 106 métodos comparados del fixture coinciden con la JVM en 5 044 casos.

`Iterators.java` quita elementos con el iterador de una lista, de un conjunto y de las tres vistas de un mapa, y prueba `remove` antes de `next` o dos veces, y un mapa que cambia bajo su iterador. Los 96 métodos del fixture coinciden con la JVM en 4 559 casos.

`Sets.java` prueba el orden de un conjunto de cadenas, una variable `Collection` que es lista o conjunto según el caso, `keySet().remove` de una clave con valor `null` y `keySet().add`. Los 91 métodos del fixture coinciden con la JVM en 4 324 casos.

`Maps.java` compara el orden de las tres vistas tras varios redimensionados, claves que chocan en una cubeta (9 y 10 claves redimensionan en lugar de crear un árbol; 15 darían un árbol), `remove`, claves y valores `null`, `setValue`, `clear` seguido de nuevas inserciones, la modificación durante el recorrido y la capacidad negativa. Los 87 métodos del fixture coinciden con la JVM en 4 132 casos. La prueba enlazada fija el orden de las claves que chocan con los valores que imprimió la JVM.

#### `toString` de cualquier objeto

Una tercera función del módulo resuelve `toString` por el identificador de clase:

- una cadena se devuelve a sí misma;
- una caja escribe su valor como su `toString`, decimales incluidos;
- un `StringBuilder` devuelve su contenido;
- una clase del JAR llama a su sobrescritura compilada, propia o heredada.

Una lista o un conjunto se escriben `[a, b]`, un mapa `{k=v, k2=v2}` y una entrada `k=v`, como `AbstractCollection`, `AbstractMap` y `HashMap.Node`. Cada elemento pasa por la misma función, en el orden de los iteradores, y una colección que se contiene a sí misma escribe `(this Collection)` o `(this Map)`. Una excepción escribe el nombre de su clase y, si tiene mensaje, `: mensaje`, como `Throwable.toString`. Quedan fuera el *hash* de identidad de `Object.toString`, el mensaje de una excepción que lanzó la JVM y una excepción del JAR que sobrescribe `getMessage`, con el estado 11, igual que una sobrescritura que no compiló. También queda fuera un anidamiento de más de 512 niveles, que en la JVM acabaría en `StackOverflowError`. La función de `toString` se declara junto a las de `equals` y `hashCode`, pero se define después de las de los mapas, porque escribe sus instantáneas.

`Printed.java` escribe listas anidadas con `null` y una que se contiene a sí misma, mapas de los dos tipos con sus tres vistas, conjuntos y excepciones con y sin mensaje, una de ellas del JAR. El caso que captura una excepción de la JVM queda fuera exactamente cuando la captura. Los 111 métodos comparados del fixture coinciden con la JVM en 5 250 casos. La concatenación con `+` admite ahora cualquier referencia, con `"null"` para `null`, y también `String.valueOf(Object)`. El grafo de llamadas cuenta cada `toString` del JAR como destino de esas llamadas.

`Texts.java` prueba una sobrescritura heredada, cajas de todos los tipos, un `StringBuilder` y `null` dentro de una concatenación, `String.valueOf` de `null` y un objeto sin sobrescritura, que queda fuera. Los 103 métodos comparados del fixture coinciden con la JVM en 4 902 casos.

#### `equals` y `hashCode` de cualquier objeto

Una llamada a `equals` o `hashCode` sobre `Object`, una interfaz o una clase del JAR va a una función del módulo que elige por el identificador de clase:

- las cadenas y las cajas usan su comparación;
- una clase del JAR que sobrescribe el método, o lo hereda de una superclase que lo hace, llama a esa versión compilada;
- el resto usa la de `Object`: `equals` compara identidad.

`Object.hashCode` es el *hash* de identidad de la JVM, que nadie puede reproducir, así que da el estado 11 (fuera del frontend). Lo mismo ocurre con una sobrescritura que no se compiló y con `ArrayList`, que compara y resume sus elementos. El grafo de llamadas cuenta cada sobrescritura como destino posible de esas llamadas y de las búsquedas en listas, así que una recursión a través de ellas pasa por la cuenta de profundidad. `java.util.Objects` compila `requireNonNull` (con y sin mensaje, `NullPointerException` si es nulo), `equals`, `hashCode` y `hash`, con el `equals` y el `hashCode` de cada objeto; un `hashCode` que usa `Objects.hash` ya no se pierde por recursión. `Checks.java` y `Recursion.java` (Fibonacci, recursión mutua, un árbol y una cuenta que pasa de 512 niveles) coinciden con la JVM: los 160 métodos comparados del fixture, en 7 427 casos.

`Equality.java` prueba una sobrescritura heredada en ambos sentidos, la identidad de una clase sin sobrescritura, `equals(null)`, y `indexOf`, `contains` y `remove(Object)` sobre cadenas, cajas, objetos propios y `null`. Los 81 métodos del fixture coinciden con la JVM en 3 871 casos.

`Lists.java` prueba el crecimiento, los índices fuera de rango, el `for-each`, la modificación durante el recorrido, un iterador agotado y la capacidad negativa. Las cinco excepciones aparecen en los casos. Los 78 métodos del fixture coinciden con la JVM en 3 717 casos.

#### Cajas

`Boolean`, `Byte`, `Short`, `Character`, `Integer`, `Long`, `Float` y `Double` son objetos inmutables con su valor detrás del identificador de clase, y `Number` es la superclase abstracta de los numéricos. Se compilan:

- `valueOf` (el *autoboxing* de javac), que devuelve el objeto de la caché de la JDK para los valores que esta guarda: de -128 a 127, `char` de 0 a 127 y los dos `Boolean`. Esos objetos son datos del módulo, así que `==` entre cajas da lo mismo que en Java. Los demás valores se crean en el área de la llamada;
- `booleanValue`, `charValue` y las conversiones de `Number` (`intValue`, `longValue`, `doubleValue`…), con la conversión primitiva de Java, saturación incluida;
- `equals`, que en `Float` y `Double` compara los bits (NaN igual a NaN, 0.0 distinto de -0.0), y `hashCode`;
- `Boolean.TRUE` y `Boolean.FALSE`.

Desempaquetar `null` da `NullPointerException`. Como son inmutables y sus campos son primitivos, un campo estático puede guardar una caja. Faltan `compareTo`, `toString` y las llamadas a través de `Number` cuyo receptor no es una caja concreta.

`Boxes.java` prueba la identidad a ambos lados de la caché, `equals` con NaN y -0.0, los `hashCode`, las conversiones de `Number`, `Boolean.TRUE`, el desempaquetado de `null` y un acumulador `Long` en un bucle. La prueba enlazada comprueba los bordes 127, 128, -128 y -129. Los 73 métodos del fixture coinciden con la JVM en 3 476 casos.

#### Excepciones

`athrow` deja el objeto lanzado en la tercera palabra del área, que ahora es `[siguiente, fin, excepción]`, con el estado 10. Las excepciones que lanza la propia JVM conservan su estado (1, 2, 4, 5, 7, 8 y 9) y solo se convierten en objeto si un manejador las captura. En un método con tabla de excepciones, cada lanzamiento, en el propio método o en una llamada, salta a un único bloque de desenrollado. Ese bloque lee el índice de la instrucción y elige la primera entrada de la tabla que la cubre y cuya clase coincide, como la JVM. Si ninguna coincide, el método vuelve con la excepción. `finally` funciona igual, con su entrada sin tipo. Un área llena o un inicializador fallido no son excepciones Java y nunca se capturan.

Las clases de la JDK que se crean, lanzan y capturan son `Throwable`, `Exception`, `RuntimeException`, `IllegalArgumentException`, `NumberFormatException`, `IllegalStateException`, `ArithmeticException`, `NullPointerException`, `IndexOutOfBoundsException` y sus dos variantes, `NegativeArraySizeException`, `ClassCastException` y `UnsupportedOperationException`. Guardan `detailMessage` y `cause` delante de los campos de sus subclases del JAR. Sus constructores se compilan y `getMessage` también, si ninguna clase del JAR lo sobrescribe. El mensaje de una excepción de la JVM, como `/ by zero`, no se reproduce: leerlo da el estado 11 y el caso queda fuera. Un manejador de una clase que el frontend no puede lanzar, como `IOException`, deja fuera el método.

Un método exportado que termina con una excepción devuelve el estado 10 y el identificador de su clase. `aot-general-compile` escribe `classes.tsv` y `aot-general-run` informa `exc:` con el nombre simple, como `Class.getSimpleName`. `Oracle.java` informa así cualquier excepción que no sea un `Error`.

`Exceptions.java` prueba excepciones propias con jerarquía que escapan o se capturan desde otro método, capturas de lo que lanza la JVM, `finally` anidado, una excepción lanzada desde un manejador y manejadores dentro de un bucle. Los 66 métodos del fixture coinciden con la JVM en 3 145 casos. En Minecraft se compilan 387 métodos y coinciden los 343 que la JVM ejecuta (antes 337), en 16 425 casos, con 57 `IllegalArgumentException`.

#### Interfaces del servidor

Una interfaz de fuera de la JDK a la que se llama con `invokeinterface` y que ninguna clase conocida implementa, como las de Bukkit, es una interfaz del servidor. Sus objetos pertenecen al servidor, que guarda en su memoria una envoltura `[id de pumpkin/Foreign, identificador]` por objeto. Así `==` entre ellos es la identidad de Java. Cada método llamado tiene una posición en la tabla exportada `pumpkin_aot_host`, que el servidor rellena antes de la primera llamada. La posición `i` es `fn(posición, receptor, argumentos…, estado, área) -> i64`, y las referencias van como su puntero. Pasan enteros de hasta 64 bits, cadenas y objetos del servidor, hasta cuatro argumentos. Un receptor nulo da `NullPointerException`, y el estado se comprueba después de la llamada, por si el servidor lanza. Las cadenas que el servidor devuelve o pasa son objetos inmutables con la disposición del módulo, construidos en su memoria con los identificadores de clase que el módulo exporta (`pumpkin_aot_string_id`, `pumpkin_aot_foreign_id`). `aot-general-compile` escribe las posiciones en `host.tsv`. Un método exportado puede recibir ahora cadenas y objetos del servidor. `instanceof` y `checkcast` sobre estas interfaces, `equals` y `hashCode` de sus objetos y los decimales en sus llamadas quedan fuera.

Para comparar con la JVM sin servidor, `aot-general-run` y `Oracle.java` usan el mismo anfitrión determinista. Cada llamada se anota como `nombre#identificador(argumentos)`. Una cadena devuelta es `nombre#identificador`, un booleano la paridad del identificador, un número `identificador × 10 + argumentos` y un objeto el del identificador + 100. En la JVM es un `java.lang.reflect.Proxy` por identificador. El resultado de cada caso lleva detrás sus llamadas en orden (`ok:…;llamada|llamada`), y `compare.py` compara también eso. `cases.py` genera cadenas (`s` y UTF-8 en hexadecimal) y objetos (`h` e identificador, `h0` es nulo).

`tests/fixtures/general-aot-host` imita un plugin y su API. La API tiene las interfaces `Sender` y `Player`, y el plugin comprueba permisos, envía mensajes, encadena objetos, compara identidad y desreferencia un `null`. Sus 4 métodos coinciden con la JVM en 192 casos, llamadas incluidas. La prueba `calls_the_server_through_its_interfaces_like_java`, con `PUMPKIN_AOT_HOST_JARS`, comprueba el registro de llamadas. En Minecraft entran los métodos que reciben objetos de fuera del código compilado: se compilan 450 métodos y coinciden los 399 que la JVM ejecuta, en 18 690 casos.

#### Plugins Bukkit con la API de Paper

Con `paper-api-26.3.build.205-stable.jar` como biblioteca, el frontend compila 21 métodos de CommandWhitelist 2.13.1, 9 de Chunky 1.5.66 y 12 de LuckPerms 5.5.71 (18 y 7 antes de los métodos de `String`), ya con las interfaces del servidor (antes 12, 5 y 2). Todos coinciden con la JVM, también en las llamadas al servidor. Lo que deja fuera el resto es la propia API: `new` de clases que no son simples (735 a 966 por plugin), llamadas a objetos de Bukkit, Paper o de bibliotecas incluidas (667 a 1 065) y clases con `<clinit>` de fuera del JAR. Ese es el paso de la fila 11: un puente entre las interfaces de Bukkit y Pumpkin.

Medirlo destapó un fallo. `calls` cuenta como destino posible de un `equals` a través de `Object` cada sobrescritura, aunque no se haya compilado, y el emisor intentaba llamarlas todas directamente. Ahora solo declara las compiladas; la función de despacho ya informaba de las demás como no soportadas. `Equality.java` incluye una sobrescritura `synchronized`, que no se compila, como prueba de regresión.

#### Bibliotecas

`aot-general-compile <jar> <dir> [bibliotecas…]` lee también las clases de los JAR de biblioteca, que resuelven llamadas, campos, interfaces y lambdas. Solo se exportan los métodos del JAR principal, y una clase de ese JAR prevalece sobre la de una biblioteca con el mismo nombre.

Un campo estático puede tener ahora como tipo una interfaz. Para ello, cada clase cuyo objeto podría guardar debe tener solo campos primitivos o ser inmutable (cadenas y lambdas). Así, una llamada posterior no puede dejar en el área permanente una referencia a su propia área. `Object`, `Cloneable` y `Serializable` siguen fuera, porque podrían guardar un array de referencias.

`tests/fixtures/general-aot-library` tiene una biblioteca con una interfaz y una clase, al estilo de `Vector3fc` y `Vector3f` de joml, y una aplicación que guarda objetos de la biblioteca en campos estáticos de tipo interfaz desde su `<clinit>`. Sus dos métodos coinciden con la JVM en los 96 casos. La prueba `resolves_a_library_jar_and_exports_only_the_application`, con `PUMPKIN_AOT_LIBRARY_JARS`, comprueba que solo se exportan los métodos de la aplicación. Con joml, Minecraft no cambia: `Mth.<clinit>` llena sus tablas con `Math.sin`, que sigue fuera (ver abajo).

#### Métodos estáticos de `java.lang`

`src/aot/general_library.rs` traduce en el sitio las operaciones exactas de `Math` y `StrictMath`:

- `floor`, `ceil`, `rint` y `round`, este último como `floor(x + 1/2)` exacto y saturado;
- `signum`, `nextUp` y `toIntExact`;
- `floorMod` y `floorDiv` de `long` con `int`;
- `clamp(long, int, int)`, con `IllegalArgumentException` (estado 9) si el intervalo está vacío;
- `addExact`, `subtractExact` y `multiplyExact`, con `ArithmeticException` si desbordan.

De `Double`, `Float`, `Integer` y `Long` traduce `isNaN`, `isInfinite`, `isFinite`, las conversiones de bits (con el NaN canónico de `doubleToLongBits`), `compare` con el orden total de Java, `signum`, `bitCount`, los ceros iniciales y finales y `hashCode`.

`asin`, `acos` y `atan` de `Math` y `StrictMath` coinciden bit a bit con la JDK. La JDK los calcula con fdlibm 5.3 (`FdLibm.java`, ya que `Math` no los trata como intrínsecos). El runtime en C del módulo lleva una versión de esas tres funciones portada del *crate* `libm` (MIT), que procede de musl y de FreeBSD msun con el aviso de Sun. Se compila con `-ffp-contract=off` para que ninguna multiplicación y suma se fusione. `benchmarks/general_aot/fdlibm` las compara con `Math` y `StrictMath` en 30 017 valores cada una, sin diferencias.

`sinh`, `cosh`, `expm1`, `log1p`, `hypot` y `atan2` de `Math` y `StrictMath`, y `StrictMath.exp`, también coinciden bit a bit: están portadas directamente de fdlibm 5.3 (la versión de `FdLibm.java`, con su aritmética de palabras de 32 bits con signo), no de musl. `benchmarks/general_aot/fdlibm/check_more.c` las compara con los mismos valores de la JVM: 0 diferencias en 30 017 valores (12 000 pares para `hypot` y `atan2`), con `Math` y con `StrictMath`. `Mvs.java` mide en la JVM cuándo `Math` y `StrictMath` dan bits distintos con 2 millones de valores por función: `sin`, `cos`, `tan`, `exp`, `log`, `log10`, `pow`, `cbrt` y `tanh` difieren en un 2 % a un 13 % de los valores, porque HotSpot las sustituye por sus rutinas de Intel; `sinh`, `cosh`, `expm1`, `log1p`, `hypot` y `atan2` no difieren nunca. Esas nueve de `Math` usan ahora las propias rutinas de HotSpot: ver [rutinas de HotSpot](#rutinas-de-math-de-hotspot). `StrictMath.log` también está portada de fdlibm (0 diferencias con `StrictMath`; `Math.log` difiere en 288 de 30 017). `Hyperbolic.java` prueba las nuevas a través del compilador: los 148 métodos comparados del fixture coinciden con la JVM en 7 039 casos.

`tests/fixtures/general-aot-objects/fixture/Library.java` prueba cada llamada. Con el resto del fixture, los 55 métodos coinciden con la JVM en 2 615 casos. En Minecraft se compilan 381 métodos y coinciden los 337 que la JVM ejecuta (antes 311), en 16 137 casos.

#### Enums

El compilador incluye su propio `java.lang.Enum` (`src/aot/jdk/java/lang/Enum.java`, compilado en `Enum.class`), con el estado de la JDK (`name` y `ordinal`) y sus métodos sin reflexión: `name()`, `ordinal()`, `toString()`, `equals` por identidad y `compareTo` por ordinal. Lo lee como una clase de biblioteca más, así que un enum del JAR es una clase simple con superclase. Su `<clinit>` crea las constantes en el área permanente, y las sobrescrituras de una constante, como un `toString` propio, pasan por el despacho virtual habitual. `values()` clona `$VALUES`. El `clone()` de un array copia sus palabras en el área de la llamada, y el `checkcast` al tipo del array solo se acepta justo después de ese `clone()`, donde no puede fallar. Las tablas `$SwitchMap$` que javac genera para un `switch` sobre un enum de otro archivo son clases con `<clinit>` que capturan `NoSuchFieldError`. El `switch` exhaustivo lanza `MatchException` si ningún caso coincide. Las dos excepciones y sus superclases se añadieron a las de la JDK. Para que las clases puedan guardar el nombre, los campos de tipo `String` se aceptan en cualquier clase simple, porque las cadenas son inmutables. Quedan fuera `valueOf`, `getDeclaringClass` y `hashCode`, que dependen de la reflexión o de la identidad. El `compareTo` entre dos tipos de enum, que solo se alcanza con tipos crudos, no lanza `ClassCastException`. `Enums.java` y `Season.java` prueban ordinales, nombres, la sobrescritura de `toString`, comparaciones, los dos tipos de `switch` y la copia de `values()`. Los 237 métodos comparados del fixture coinciden con la JVM en 11 107 casos. En Minecraft no cambia la cifra (471 compilados, 419 idénticos): sus enums también dependen de interfaces y campos de tipos de Mojang, como `StringRepresentable` y los `Codec`.

## Llamadas a métodos sin compilar

Una llamada estática o de objeto a un método del JAR que no compiló ya no deja fuera al método que llama. Los tipos salen del descriptor, la llamada estática inicializa la clase como la JVM y luego da el estado 11, y el despacho virtual da el estado 11 para el receptor cuyo método falta. Antes, un solo método sin compilar arrastraba a todos los que lo llamaban. La recursión se detecta ahora con las componentes fuertemente conexas de Tarjan, en tiempo lineal. La búsqueda desde cada método era cuadrática: con todas las clases como simples, la compilación de Minecraft no terminó en tres horas y con Tarjan termina en 13 minutos. Aun así, aceptar campos de cualquier tipo compila menos métodos (443), así que sigue fuera.

El oráculo (`Oracle.java`) guardaba en una sola lista las llamadas al servidor de todos los casos. Un caso que superaba los 2 s seguía ejecutándose en segundo plano y la modificaba, así que los casos siguientes daban `ConcurrentModificationException` y quedaban descartados. Ahora cada hilo tiene su lista y el caso se cancela. El motivo de cada descarte va a la salida de error. Con los dos cambios, en Minecraft se compilan 497 métodos y coinciden con la JVM los 421 que esta ejecuta, en 19 690 casos. Los 55 que la JVM descarta dependen sobre todo de clases cuyo `<clinit>` necesita el `Bootstrap` del juego, como `ChunkLevel`. Los métodos que todavía no se compilan no se cuentan.

Una clase del JAR cuyo `<clinit>` no compila recibe un inicializador que solo da el estado 11. Un `getstatic`, `putstatic`, `new` o `invokestatic` desde otra clase la inicializa como la JVM, así que ese uso da el estado 11 en vez de dejar fuera al método. Los métodos de la propia clase siguen exportándose sin inicializador, como antes. Los datos de todos los campos estáticos se declaran. El comparador trata como descartado un resultado nativo que empieza por `skip`, aunque lleve las llamadas al servidor hechas antes. En Minecraft se compilan 562 métodos y coinciden con la JVM los 422 que esta ejecuta, en 19 491 casos, sin diferencias. La mayoría de los nuevos llegan a clases que no se pueden inicializar o la JVM los descarta. Son la base de las fases siguientes del [plan](PLAN-9-10.md).

## Lambdas, referencias a métodos y records

Una clase que el frontend no modela, como un tipo de Mojang, cuenta ahora como una referencia opaca en las firmas. Nada compilado puede crear, llamar ni convertir a uno de esos objetos, así que en tiempo de ejecución solo puede valer `null`. Antes, una sola firma con un tipo así descartaba el método o la lambda. En Minecraft, los rechazos por `invokedynamic` bajan de 1432 a 518.

Las referencias `Tipo::método` a un método no privado se compilan cuando todos los receptores concretos de esa clase eligen el mismo método. Una referencia a través de una interfaz queda fuera, porque una lambda puede implementarla con su propio método. Las referencias `Tipo::new` inicializan la clase, crean el objeto, llaman a `<init>` y lo devuelven. `MethodRefs.java` prueba las dos y comprueba que una referencia a un método sobrescrito no se compila.

Los records extienden un `java.lang.Record` propio del compilador que solo tiene el constructor. `ObjectMethods.bootstrap` se compila con las fórmulas de la JDK:

- `toString` da `Nombre[a=1, b=x]` a través de la concatenación.
- `hashCode` acumula `31 * h + hash(componente)` desde 0, con el `hashCode` de cada caja.
- `equals` exige la misma clase y compara cada componente en orden. Los decimales se comparan como `Float.compare` y `Double.compare`, y las referencias con `Objects.equals`.

`Records.java` prueba todos los tipos de componente, `null`, NaN, `-0.0`, un record anidado y uno vacío. Los 244 métodos comparados del fixture coinciden con la JVM en 11 454 casos.

La compilación de Minecraft bajó de 250 a 80 segundos en *release*. `host_interfaces` consultaba `family` en cada `invokeinterface` de Minecraft, más de 100 000 veces, y ahora lo hace una vez por interfaz. El despacho y las referencias a métodos usan un índice de instancias por clase. Cinco métodos de Minecraft dejaron de compilarse, como `PermissionSet.lambda$static$0`. Llamaban a interfaces del juego que nadie implementaba y que el frontend trataba como interfaces del servidor; ahora las implementan sus lambdas. En Minecraft se compilan 557 métodos y coinciden con la JVM los 416 que esta ejecuta, en 19 201 casos.

## Colecciones en campos estáticos

Las operaciones que cambian una lista, un mapa, un conjunto, un iterador, una entrada o un `StringBuilder` aplican antes la barrera de escritura a su receptor. Son `add`, `set`, `remove`, `clear`, `put`, `compute*`, `merge`, `setValue`, `append` y el avance de un iterador. `Iterator.remove` la aplica al mapa o a la lista del iterador, y `get` la aplica a un `LinkedHashMap` en orden de acceso, que mueve el nodo que lee. Antes, una lambda creada en `<clinit>` que capturase una lista podía dejar la lista permanente apuntando al área de una llamada. Ahora ese cambio da el estado 11, y un campo estático puede guardar cualquier referencia que el frontend conozca: colecciones, `StringBuilder`, `Object` y arrays. `Barriers.java` lee una lista y un mapa construidos por el inicializador y comprueba que cambiarlos desde una llamada, directamente o con una lambda del inicializador, da el estado 11.

## Monitores

El servidor llama a un módulo desde un solo hilo a la vez, como ya exigen sus indicadores de inicialización, el área permanente y la cuenta de profundidad. Ningún otro hilo puede tener un monitor, así que de `monitorenter` y `monitorexit` solo se observa el `null`, que da `NullPointerException` como en la JVM. Los métodos `synchronized`, también los estáticos, se compilan igual que los demás. javac empareja cada salida con su entrada, también en el manejador que libera el monitor al salir por una excepción, así que su bytecode no produce `IllegalMonitorStateException`. `Monitors.java` prueba bloques anidados, un método `synchronized` de instancia y otro estático, el `null` y una excepción dentro del bloque. `Equality.locked`, un `equals` sincronizado, ya se ejecuta. Los 250 métodos comparados del fixture coinciden con la JVM en 11 730 casos, y en Minecraft siguen sin diferencias los 416 métodos. Desde que un hilo de generación puede ceder el módulo a mitad de una llamada (ver [hilos](#hilos-y-cesión-del-módulo)), el módulo cuenta los monitores que tiene: `monitorenter` y la entrada de un método `synchronized` suman uno, y `monitorexit` y sus retornos restan uno. Con la cuenta por encima de 0, el hilo no cede el módulo. Una excepción que sale de un método `synchronized` deja la cuenta arriba. Eso solo impide ceder hasta la siguiente llamada externa, que la pone a 0. Falta `new Object()`, el cerrojo más habitual: `Object` todavía no es una clase instanciable del frontend.

## Operaciones sin modelar

Lo que el frontend no modela ya no deja fuera al método: da el estado 11 al ejecutarse, y el resto del método se compila. Son:

- las llamadas a clases y métodos que no modela, también los estáticos de la JDK y de las bibliotecas;
- los campos de esas clases y los campos estáticos de esos tipos;
- `new` de una clase que no puede crear;
- los `invokedynamic` que no son lambdas, concatenaciones ni records;
- `checkcast` e `instanceof` a un tipo desconocido o del servidor.

Un objeto de esos tipos solo puede valer `null` en el módulo. Por eso una llamada sobre él comprueba antes el `null` y da `NullPointerException` como la JVM, y `checkcast` e `instanceof` dejan pasar el `null` y solo dan el estado 11 con un objeto. `instanceof` a una interfaz del servidor da ahora el estado 11 en vez de `false`, porque un objeto real del servidor puede implementarla. El oráculo de LuckPerms coincidía antes solo porque su proxy no la implementa.

Muchos `<clinit>` se compilan así y dan el estado 11 al llegar a algo sin modelar. Esa inicialización queda rechazada (estado 3), que no es el fallo de Java (estado 2). Sus métodos se siguen ejecutando como antes, cuando ese `<clinit>` no compilaba, y el acceso a sus campos estáticos pasa por el inicializador y da el estado 11, porque no tienen el valor de Java. Sin este estado, 191 métodos que coincidían con la JVM, como `ChunkPos.getZ`, pasaban a dar siempre el estado 11.

`checkcast` e `instanceof` a un array leen la etiqueta del array, que ocupa el lugar de la mitad alta del identificador de clase de un objeto, siempre 0. Un array de primitivos y `Object[]` se comprueban exactamente. Otro array de referencias no guarda la clase de sus elementos, así que da el estado 11 si no es `null`. `ArrayCasts.java` prueba los dos casos y la `ClassCastException`.

El oráculo informaba cualquier subclase de `IllegalArgumentException` como su superclase, y `NumberFormatException` aparecía como diferencia en `ISO8601Utils.parseInt` de Gson. Ahora conserva el nombre de la clase lanzada. En Minecraft se compilan 702 métodos y coinciden con la JVM los 461 que esta ejecuta, en 20 064 casos, sin diferencias. En CommandWhitelist coinciden 24, en Chunky 10 y en LuckPerms 13. Los 252 métodos comparados del fixture coinciden en 11 835 casos.

## Constantes, estáticos y arrays sin modelar

Un `ldc` de algo que el módulo no puede crear da el estado 11 al ejecutarse: un literal de una clase que no modela, un `MethodHandle`, un `MethodType` o una constante dinámica. Un `putstatic` de referencia fuera de `<clinit>` se compila con una barrera para el valor. `null`, un objeto permanente, un literal o un objeto del servidor se guardan; un objeto del área de la llamada, que desaparecería al volver, da el estado 11.

Un `anewarray` de un tipo que el frontend no modela crea un array con una etiqueta propia, que solo puede contener `null`. Un `aastore` de un objeto en él da el estado 11, porque Java lanzaría `ArrayStoreException`, y `Object[]` lo acepta como array de referencias.

Un manejador de una clase que el frontend no modela, como `UncheckedIOException`, nunca captura nada. Todas las excepciones que lanza el módulo son de clases modeladas, con sus superclases, así que se omite en vez de dejar fuera al método. `Unmodelled.java` prueba los cuatro casos.

## Caché de los módulos generales

`aot-general-cache <jar> <caché> [bibliotecas]` guarda el módulo en `<caché>/<identidad>` y lo reutiliza mientras esa identidad no cambie. La identidad es el SHA-256 de:

- la ABI del runtime;
- las fuentes del compilador general, el runtime en C, `general_libm.S`, los `Enum` y `Record` propios, `native.rs`, `bytecode.rs` y `Cargo.lock`;
- el destino (triple y opciones de Cranelift);
- las opciones de enlace de `cc`;
- los bytes de cada JAR en orden, el de la aplicación y los de sus bibliotecas.

Las dependencias y los *mappings* son JAR, así que cambiarlos da otro módulo. El módulo se escribe en un directorio aparte y se renombra al terminar, así que nunca se lee a medias. `general_module_cache_follows_every_input` comprueba que se reutiliza y que se recompila con otra biblioteca, con otro contenido del JAR o con otras opciones.

En Minecraft se compilan 706 métodos y coinciden con la JVM los 462 que esta ejecuta, en 20 102 casos. En Chunky coinciden 11. Los 256 métodos comparados del fixture coinciden en 11 957 casos.

## Métodos alcanzables y métodos `void`

Una firma con un tipo que el frontend no modela ya no descarta el método: el tipo cuenta como referencia opaca, igual que en las llamadas. Los candidatos de Minecraft pasan así de unos 12 700 a 30 700, y tiparlos y generarlos todos llevaba más de diez minutos. Ahora solo se tipan y compilan los que alcanza un punto de entrada:

- sus llamadas;
- las lambdas, con su cuerpo y su destino;
- el `<clinit>` de cada clase que usan, con sus superclases;
- los `equals`, `hashCode`, `toString` y `compareTo` que pueden llamar las colecciones y las funciones de objetos.

Un método inalcanzable nunca se llama, así que podarlo no cambia ningún resultado. Los métodos estáticos `void` también son puntos de entrada: se comparan por su estado, sus excepciones y sus llamadas al servidor. `<clinit>` no lo es. En Minecraft se exportan 932 métodos en unos cinco minutos (*release*) y solo quedan 10 rechazos: 8 métodos demasiado largos y 2 `multianewarray`.

### Oráculo aislado

El oráculo ejecuta en la JVM cada método exportado con argumentos generados, y algunos de Minecraft escriben en el sistema de archivos. Al exportar los métodos `void`, uno borró los archivos del directorio de trabajo del oráculo y creó directorios con los nombres de los casos. No tocó nada fuera de ese directorio. Desde entonces la JVM del oráculo se ejecuta con todo el sistema de archivos en solo lectura, sin red y con un `/tmp` privado:

    bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --unshare-all --die-with-parent --chdir "$PWD" java -cp <oracle> Oracle manifest.tsv cases.tsv <classpath>

Una escritura da `IOException` en la JVM, y el módulo, que no tiene entrada ni salida, da el estado 11, así que ese caso no se compara. El oráculo escribe sus resultados y motivos en sus propios descriptores y descarta lo que imprime el código probado, que antes se mezclaba con los resultados. También adjunta las llamadas al servidor a un resultado de excepción, como el host nativo: `TranslatableTag.lambda$claim$0` de CommandWhitelist llama a `tag` antes de su `NullPointerException`.

En Minecraft coinciden con la JVM los 485 métodos que esta ejecuta, en 21 190 casos, sin diferencias. La JVM descarta 247 porque su `<clinit>` necesita el `Bootstrap` del juego, y el módulo da el estado 11 en todos los casos de otros 276. En CommandWhitelist coinciden 46 métodos, en Chunky 11 y en LuckPerms 15.

## Clases rechazadas y bibliotecas de Minecraft

Un `new` o una llamada estática a una clase cuya inicialización está rechazada se ejecutan sin esa inicialización. Da igual que el rechazo venga de un `<clinit>` que no compila o de uno que da el estado 11 al ejecutarse. El valor del objeto o de la llamada no depende de ella, y cada campo estático de la clase sigue comprobándola y da el estado 11. Es lo que ya hacían las exportaciones de la propia clase. `getstatic` y `putstatic` siguen siendo estrictos.

Así, `Util.make`, cuyo `Util` tiene un `<clinit>` con *pools* de hilos y `LOGGER`, se ejecuta dentro del `<clinit>` de `Mth`. Minecraft se compila además con JOML como biblioteca, porque `Mth` crea tres `Vector3f`. `Unmodelled.java` prueba una llamada y un campo estático de una clase rechazada.

En Minecraft se exportan 926 métodos y coinciden con la JVM los 542 que esta ejecuta, en 24 304 casos, sin diferencias. Son el 80 % de los 679 que la JVM puede ejecutar sin el `Bootstrap` del juego. En CommandWhitelist coinciden 48, en Chunky 11 y en LuckPerms 15.

## Estáticos finales plegados

`BlockPos.getX` solo lee campos `static final int` como `X_OFFSET` y `PACKED_HORIZONTAL_LENGTH`. Su `<clinit>` los calcula con `Mth.log2(Mth.smallestEncompassingPowerOfTwo(30000000))` después de crear códecs, que el frontend no modela. Al ejecutarse se queda en el estado 11 y la lectura estricta daba el estado 11.

El compilador ahora ejecuta, al compilar, el `<clinit>` de cada clase con un intérprete pequeño. Lo que no modela es un valor desconocido, y se detiene en un salto sobre un valor desconocido, en un `throw` o al agotar un millón de pasos por inicializador. Sigue las llamadas estáticas del JAR con argumentos conocidos. Cada campo `static final` de tipo primitivo que ve guardar queda con ese valor, porque Java solo lo guarda en el `<clinit>` de su clase y una vez. `getstatic` de ese campo inicializa la clase como una llamada. Un rechazo no lo impide y una excepción de la inicialización se propaga, y después da la constante.

Solo se leen campos finales, porque una llamada que no sigue podría cambiar cualquier otro. Un array pierde su contenido cuando va a donde el intérprete no ve. También lo pierde en una llamada que no sigue mientras un campo estático lo guarda, salvo que el campo sea privado y ningún otro método de su clase o de sus clases anidadas lo lea y escriba en un array. Así, la tabla de De Bruijn privada de `Mth.ceillog2` sobrevive a la lambda de la tabla de senos. Se supone que el resto del `<clinit>` termina como en el juego. Si en el oráculo no terminara, la diferencia aparecería en la comparación.

En Minecraft se pliegan 2484 campos, y `BlockPos` obtiene sus valores reales (26, 12, 38 y las máscaras). Coinciden con la JVM 551 métodos, 9 más, en 24 736 casos y sin diferencias. La JVM ejecuta al menos un caso en 707 métodos exportados, así que coincide el 78 %. La cifra anterior del 80 % (542 de 679) dejaba fuera del total los métodos con algún caso que la JVM salta. El fixture y los tres plugins siguen sin diferencias.

`Folded.java` prueba un `<clinit>` que lee una propiedad del sistema antes de calcular sus finales con bucles, una tabla privada y llamadas propias. Los métodos que solo leen esos finales se ejecutan, y el que lee la propiedad da el estado 11.

También se modelan `Character.isWhitespace(int)` y `Character.isSpaceChar(int)` con los separadores de Unicode, `Math.clamp` de `double` y `float` con su `IllegalArgumentException`, `HashCommon.mix` de fastutil, y `IntMath.gcd`, `Floats.isFinite` y `Doubles.isFinite` de Guava. `Characters.java` los prueba en los bordes de cada rango. Coinciden 556 métodos de Minecraft (79 %) y 267 del fixture.

`Pattern.compile` crea ahora un `Pattern` con su expresión y sus opciones, como objeto del módulo que un estático puede guardar. El runtime en C solo lo crea cuando está seguro de que Java compila la expresión: literales, los escapes conocidos, `.`, anclas, clases simples, grupos (normales, sin captura, con nombre, de anticipación y con opciones en línea), alternativas y un cuantificador por átomo. Una opción desconocida da `IllegalArgumentException`, como en la JDK, y `COMMENTS` o `CANON_EQ` dan el estado 11. Lo demás también da el estado 11, nunca otro resultado. Así compilan los inicializadores de `StringUtil` y `FileUtil`, aunque sus métodos aún necesitan `Matcher`, `StringUtils` de Commons Lang o `String.chars()`. `Math.nextDown` también está, y con él el inicializador de `GradientNoise`. `Patterns.java` prueba patrones en un inicializador y en un método, expresiones válidas y no válidas para Java, opciones y `nextDown`. Coinciden 557 métodos de Minecraft (79 %) y los del fixture.

Una clase cuyos campos de instancia son interfaces de los JAR también es simple, porque una interfaz, como `Object`, solo puede guardar lo que el módulo crea. Así compila, por ejemplo, `SimpleCommandExceptionType` de Brigadier. Una interfaz de los JAR que alguna clase del módulo implementa puede llegar además del servidor, como el `BootstrapContext` o el `RandomSource` que el oráculo pasa con un `Proxy`: es una interfaz mixta. Una llamada sobre una de ellas mira la clase del receptor; la de un objeto del servidor va a su ranura de la tabla (o da el estado 11 si no la tiene), y la de un objeto del módulo se despacha como siempre. El anfitrión de pruebas escribe un objeto del módulo como `#null`, igual que el `Proxy` de la JVM. Coinciden 597 de los 752 métodos que la JVM ejecuta (79 %); el total crece porque se exportan más métodos. `TestFunctionLoader.runLoaders` difiere en la ejecución completa del oráculo porque un caso anterior de `registerLoader` deja un cargador en su lista estática; solo, en una JVM nueva, da lo mismo que el módulo.

Una clase se inicializa ahora como dice el JLS (12.4.2): su superclase, después las superinterfaces que declaran algún método por defecto, recorridas de izquierda a derecha con las de cada interfaz antes que ella, y luego la propia clase. Por eso los métodos por defecto de una interfaz con `<clinit>`, como los de `Codec` de DataFixerUpper, ya se despachan. Un campo de una interfaz común de la JDK (colecciones, `java.util.function`, `Comparator`, `Runnable`, `CharSequence`, `Comparable`) cuenta como `Object`, porque solo puede guardar colecciones o lambdas del módulo. `Class.desiredAssertionStatus` da `false`, como una JVM sin `-ea`. `InterfaceInit.java` comprueba el orden de inicialización y los valores de los métodos por defecto, también con una interfaz sin métodos por defecto, que Java no inicializa. `compare.py` empareja ahora la n-ésima ejecución de cada caso, porque un método puede ver los estáticos que dejó una ejecución anterior. Con estas piezas, `Codec`, `Identifier` y `ResourceKey` se inicializan; `ResourceKey.create` aún necesita el `computeIfAbsent` del mapa de `MapMaker` de Guava, y por eso los `bootstrap` de los datos siguen en el estado 11. Coinciden 597 de 752 métodos.

`MapMaker` de Guava y `ConcurrentHashMap` se traducen al `HashMap` modelado (`concurrent_maps`): dentro de una llamada no se recogen valores débiles ni hay otro hilo. Sus claves nulas no lanzan y su orden es el de `HashMap`, una limitación anotada en el código. Un campo estático que solo escribe su `<clinit>`, y una sola vez, guarda junto a su valor si ya se escribió. Si la inicialización de su clase se rechaza (estado 11) después de esa escritura, leerlo sigue adelante con el valor que tendría Java; los demás campos de la clase siguen rechazados. No vale para un array ni para una colección (`java.util`, fastutil, colecciones de Guava): el resto del `<clinit>` podría llenarla después. Así `Identifier`, `Registries` y las claves de `ProcessorLists`/`Pools` se usan aunque `Identifier.<clinit>` se detenga en `ByteBufCodecs` (netty). `PartialInit.java` lo comprueba, y `ConcurrentMaps.java` comprueba los mapas concurrentes. Con Minecraft, más joml, DataFixerUpper, Brigadier y Guava, coinciden 642 de 752 métodos (85 %), con la única diferencia ya conocida de `TestFunctionLoader.runLoaders`.

Al compilar Minecraft, el frontend añade también los modelos de la JDK que ya recibe un mod (`Optional`, `Arrays`, `AbstractQueue`, `IdentityHashMap`). Añade además un `Logger` de slf4j que descarta los mensajes, con `LogUtils.getLogger`, y `StringUtils.isEmpty` y `NumberUtils.toInt` de commons-lang3. Lo que se registra no es un resultado del método; un mod conserva el registro del servidor. `Set.of` y `Map.of` se reescriben a `SetsOf` y `MapsOf` de la biblioteca, que rechazan nulos y duplicados como la JDK. Mantienen el orden de inserción y son mutables, una limitación anotada en el código. `Integer.parseInt(String, int)` sigue las reglas de base de la JDK (`Radix.java`). Con `PUMPKIN_AOT_TRACE`, cada rechazo numera su sitio (`SITE` en la traza) y `aot-general-run` escribe en stderr `REFUSED <símbolo> <caso> SITE <n>`, para encontrar qué operación rechaza un caso en tiempo de ejecución. Coinciden 649 de 752 métodos de Minecraft.

Para Minecraft hay además modelos de `System.getProperty`, `AbstractCollection`, `Duration` y el nivel de `ResourceLeakDetector` de netty. `System.getProperty` devuelve `null` para una clave que la JVM no define al arrancar sin `-D`, y rechaza las claves `java.*`, `os.*`, `user.*` y similares. Con `AbstractCollection`, las colecciones inmutables de Guava son clases simples. `Duration` sigue la aritmética de la JDK. `Interners.newWeakInterner` y `newStrongInterner` pasan a `HashInterner`, que conserva la primera instancia igual; dentro de una llamada nada recoge una entrada débil. Un mod no recibe ninguno de estos modelos: el servidor puede fijar propiedades y comparte sus interners. El oráculo ejecuta todos los casos en una sola JVM, y un método puede ver los estáticos que otro dejó, como la versión que fija `SharedConstants.setVersion`. Por eso cada método que difiere se vuelve a ejecutar solo en una JVM propia, y su resultado sustituye al compartido (`COMPARE_SYMBOLS=1` hace que `compare.py` liste esos métodos). Coinciden 660 de 752 métodos (88 %), sin diferencias. Un campo de tipo caja (`Integer`, `Boolean`…) cuenta, como `String`, para que una clase sea simple: son inmutables y el frontend los modela. Así `Style` y `MutableComponent` son clases simples, con 664 de 752 métodos (la compilación de Minecraft tarda lo mismo, unos 5 minutos). `new Object()`, tal como lo escribe javac, crea un `Lock` de la biblioteca: un objeto con solo su identidad, como el cerrojo de `Suppliers.memoize`. Coinciden 665. Un `Object2ObjectArrayMap` o `Object2ObjectLinkedOpenHashMap` vacío de fastutil, en las clases de Minecraft, es el `LinkedHashMap` modelado, que itera en el mismo orden de inserción. `java.util.UUID` tiene un modelo con sus dos mitades, su texto, su igualdad, su hash y su orden. `Object.hashCode` da ahora también al compilar Minecraft un hash de identidad derivado de la dirección, como ya hacía para un mod: el de la JVM es arbitrario, y un `TagKey`, que es un record, necesita el hash de su `ResourceKey` para entrar en el interner. Coinciden 674 de 752 (89,6 %), sin diferencias. Compilando también fastutil como biblioteca (unos 16 minutos de medida en total), coinciden 677 de 754. Al compilar Minecraft, un `checkcast` o `instanceof` de un objeto del servidor a una interfaz de la JAR se rechaza: el servidor puede implementarla, y el módulo no lo sabe. Con `Integer.highestOneBit` y `LoggerFactory.getLogger` de slf4j coinciden 679 de 754 (90,05 %).

## Contenido registrado por inicializadores Fabric

Un inicializador Fabric que registra bloques y objetos ya no detiene un JAR de datos. Cuando el inicializador no es inerte ni registra comandos, `fabric_content` lo evalúa con los tipos de Mojang como valores propios. Esos tipos son `BlockBehaviour.Properties`, `Item.Properties`, `Identifier`, `ResourceKey`, los registros de `BuiltInRegistries` y `Registries`, `Block`, `DropExperienceBlock`, `BlockItem`, `UniformInt` y `ConstantInt`. La evaluación sigue los métodos estáticos y los `<clinit>` del propio JAR, y las lambdas y referencias `Block::new` de `LambdaMetafactory`. Sus efectos son `Registry.register` y `BiomeModifications.addFeature` de Fabric API. Las pestañas creativas, que son del cliente, y los *loggers* no tienen efecto. Una subclase de bloque del mod, un `Properties` sin modelar, un salto o cualquier otra llamada rechazan el JAR con la clase, el método y el *offset*.

El host registra cada bloque con su dureza, resistencia, herramienta, sonido, color de mapa, instrumento de bloque musical y experiencia, y con la tabla de botín `namespace:blocks/ruta` que trae el JAR. Cada objeto queda enlazado a su bloque. Las *features* se añaden al final de su paso de decoración en los biomas del origen vanilla de la dimensión. El parche `fabric-content-registration` añade al motor el instrumento y la experiencia de los bloques dinámicos, su tabla de botín para `/loot … mine` y las *features* añadidas a los biomas.

Skniro's Nether and End Ores 1.2.0 registra así 16 bloques, 16 objetos y 80 *features* en los biomas del Nether y del End. Se comparó con Fabric 26.3 y Fabric API 0.166.2 con la misma semilla. Los bloques colocados con `setblock` pertenecen a sus etiquetas, y `/loot spawn … mine` con un pico da el mismo botín de su tabla. Con 25 chunks del Nether forzados, los 16 recuentos de los ocho minerales del mod en dos chunks y los de cuarzo coinciden en el arranque con la caché del módulo. En el arranque en frío difieren en 3 y 1 bloques en el borde, por la decoración en paralelo de Pumpkin, que ya varía entre dos arranques iguales. Falta comprobar los IDs numéricos con un cliente Fabric.

Desde el 26-11-2026 los traductores aceptan el `accessWidener` y el `classTweaker` de un JAR cuando el archivo tiene la sintaxis v1 o v2. Ensanchar el acceso no cambia nada de lo que comprueban: ni el frontend ni los traductores imponen visibilidad, `final` ni subclases. También aceptan las configuraciones Mixin cuyas clases solo tienen manejadores `@Inject` que vuelven sin hacer nada, como el `ExampleMixin` de la plantilla de Fabric, y las configuraciones del cliente, que un servidor dedicado no carga. Con eso The Flatworld llega a la evaluación de su contenido y se detiene en sus clases de bloque propias, `ThickSlimeBlock` y `DimensionalAnchorBlock`, cuyo comportamiento es código Java.

La evaluación acepta además las clases de bloque del propio JAR que heredan de `Block` con un constructor que solo pasa sus propiedades. Sus `getSpeedFactor` y `getJumpFactor` constantes pasan a ser los factores del bloque registrado, y sus `fallOn` y `useWithoutItem` los compila el frontend general sobre las [clases del servidor](#clases-del-servidor). Acepta también `noOcclusion`, los saltos sobre valores conocidos y el `toString` que solo se pasa a un *logger*. Los datos de 1.21 que el códec de 26.3 ignora ya no detienen un JAR: `sky_color`, `fog_color`, `water_fog_color` y `music` en los efectos del bioma, `structures` en los ajustes planos, y `ultrawarm`, `natural`, `piglin_safe`, `respawn_anchor_works`, `bed_works`, `has_raids`, `effects`, `cloud_height` y `fixed_time` en los tipos de dimensión. Se comprobaron los campos de esos códecs en el JAR del servidor 26.3. Con eso The Flatworld 1.1.1 pasa la traducción.

### Anfitrión de mundo en Pumpkin

El host carga el módulo general del JAR, compilado una vez en `.aot-cache/general`, y sirve sus ranuras de clases del servidor con los objetos de Pumpkin. Los objetos son *handles* de la llamada en curso y desaparecen con ella. Una ranura que el host aún no modela da el estado 11 en el módulo, nunca un resultado inventado. `general_runtime` del workspace carga el módulo, llena su tabla con un trampolín por aridad hasta ocho argumentos y mantiene los *wrappers* con la identidad de Java y las cadenas de cada llamada. El bloque registrado recibe un `BlockBehaviour` que llama al `fallOn` compilado desde `on_landed_upon`. El parche `fabric-content-registration` hace que el aterrizaje consulte también los comportamientos de los bloques dinámicos, como ya lo hacía su uso.

Las ranuras del camino de `fallOn` siguen la semántica de vanilla: `isShiftKeyDown`, `causeFallDamage` con su multiplicador, `Block.fallOn` como el daño con multiplicador 1, `getDeltaMovement`, los campos de `Vec3`, `setDeltaMovement`, `level`, `instanceof ServerLevel` e `instanceof ServerPlayer`, y el paquete de movimiento a quienes siguen a la entidad y a la propia. También `fallDistance`, las operaciones de `BlockPos`, `getBlockState`, `canBeReplaced`, `isClientSide` y `defaultBlockState`.

The Flatworld necesita Fabric API en Fabric aunque no la declare. Su `ModBlocks` lee `CreativeModeTabs.NATURAL_BLOCKS`, que es privado en vanilla, y su propio `accessWidener` usa nombres de Yarn que 26.3 no tiene. Sin Fabric API, Fabric falla al iniciar con `IllegalAccessError`.

La acción de juego se comparó con Fabric 26.3 y Fabric API 0.166.2: dos cerdos caen desde Y=230, uno sobre 5×5 bloques de limo grueso del mod y otro sobre piedra. En los dos servidores, el primero sigue vivo con 10 de vida y el segundo muere. Coincide en el arranque en frío y en el arranque con la caché. Las únicas diferencias de texto son del arnés y del mensaje de `/time set`. El ancla dimensional (`useWithoutItem`) también se compila y se sirve. Un `Iterable` o un `Iterator` que devuelve una clase del servidor itera en el servidor. `iterator`, `hasNext` y `next` comprueban en tiempo de ejecución si el objeto es un *wrapper* del servidor, y si no siguen el modelo de colecciones. `Set.of()` sin argumentos es un objeto del servidor cuando se compila contra las clases de Minecraft, como el conjunto vacío de movimientos relativos de `teleportTo`. El servidor comprueba el id de clase de todo `Object` que recibe, de modo que un objeto del módulo nunca se lee como *handle*. Las claves de dimensión se internan en la llamada para que `==` sea la identidad de Java, y `betweenClosed` recorre x, después y, después z, como vanilla. Vanilla carga en el mismo tick los chunks que lee el ancla. Pumpkin los carga de forma asíncrona, así que la llamada corre en un hilo bloqueante que espera los chunks. Sus cambios llegan después del tick y no dentro de él. La explosión de Pumpkin no pone el fuego que pide la del Nether y el End. `Bouncy.java` prueba la iteración por el servidor. La llamada empieza en la tarea del jugador, en el runtime de Tokio, porque el hilo de simulación de Pumpkin no tiene contexto de Tokio.

Un cliente Java 26.3 con The Flatworld hizo clic derecho sobre el ancla en Fabric 26.3 y en Pumpkin. Coincidieron los tres viajes: del Overworld a `flatworld:the_flatworld`, con llegada a 152,5 65 72,5 sobre un ancla nueva y aire encima; la vuelta, que cae sobre el ancla original en 40,5 201 20,5; y un segundo viaje a una columna que ya tiene un ancla en Y=70, que lleva al jugador a 168,5 71 88,5 sin poner otra. Pumpkin repitió el resultado con la caché caliente. El arnés es `anchor.py` con la acción `use_at` de la sonda del cliente.

Las dependencias que faltaban en local se descargaron de Modrinth con permiso: Formations 1.0.4, SuperMartijn642's Core Lib 1.1.26d y Config Lib 1.1.8a, ForgeEndertech 26.3.0.1, MidnightLib 1.10.0, Architectury 22.1.7 y Forge Config API Port 26.3.1, con su SHA-512 comprobado. Con ellas, los seis mods que dependían de esas bibliotecas se detienen en las propias bibliotecas: Mixins con efectos, JAR anidados y perfiles que aún no existen.

## Clases del servidor

Las interfaces del servidor se amplían a clases. Los tipos de mundo de Minecraft (`Level`, `ServerLevel`, `Entity`, `Player`, `ServerPlayer`, `Block`, `BlockState`, `BlockPos`, `Vec3`, `MinecraftServer`, `ResourceKey` y los demás que lista `MINECRAFT_HOST`) son clases del servidor cuando el JAR no es el propio Minecraft. También lo son, en las pruebas, las clases que implementan `pumpkin/Host` y las clases de biblioteca que heredan de una. Sus objetos son de Pumpkin y ninguna parte de su código se compila.

Por la tabla del servidor pasan las llamadas virtuales y de interfaz, la llamada no virtual a la superclase, marcada `super.`, los métodos estáticos y los constructores, que devuelven el objeto que hacen. También pasan las lecturas y escrituras de campos (`get.`, `set.` y `static.`) e `instanceof` y `checkcast`, que no preguntan por `null` y lanzan `ClassCastException` cuando el servidor dice que no. Los decimales cruzan como sus bits, y una llamada lleva hasta ocho argumentos.

Una clase del JAR que hereda de una clase del servidor, como el bloque de un mod, se compila con `this` como objeto del servidor. Lo que hereda va al servidor y sus propios métodos se compilan. Sus métodos de instancia son puntos de entrada y pueden devolver un objeto del servidor. Las interfaces del servidor de antes solo aceptan llamadas, como el oráculo de la JVM, cuyos *proxies* solo implementan la interfaz.

`Bouncy.java` reproduce el `fallOn` de un bloque de limo de The Flatworld sobre `srv/Block`, `srv/Entity` y `srv/Vec`. La prueba del arnés comprueba las 10 llamadas al servidor en orden, y la llamada a `super.fallOn` al agacharse. El oráculo devuelve ahora `float` y `double`, con lo que `RandomSource.nextDouble` de Minecraft también se compara. Siguen coincidiendo los 556 métodos de Minecraft, ahora en 25 294 casos, el fixture y los tres plugins.

## Índices de despacho

El despacho a través de una interfaz recorría todas las clases concretas en cada llamada, y `overrides` todos los métodos del programa en cada llamada a través de `Object`. Ahora los dos usan índices que se calculan una vez: las clases concretas que implementan cada interfaz, lambdas incluidas, y los métodos de instancia por nombre y descriptor. La compilación de Minecraft bajó de cinco minutos a 70 segundos (*release*) con los mismos 926 métodos exportados, y la verificación completa a menos de siete minutos.

La alcanzabilidad usa además análisis rápido de tipos. Un método de instancia solo se ejecuta sobre un objeto, y los puntos de entrada solo reciben cadenas y objetos del servidor. Por eso una arista hacia uno espera a que se instancie, con un `new` o una lambda, alguna clase que lo herede. Así, los `equals`, `hashCode` y `toString` de las clases que nunca se crean no se compilan.

Aceptar campos de cualquier tipo en las clases simples haría simples 23 270 clases de Minecraft y daría 75 000 candidatos. Sin análisis de tipos son alcanzables 47 000 y con él 33 500, porque los `<clinit>` de las clases que tocan los puntos de entrada llegan a gran parte del juego. La compilación sigue sin terminar en diez minutos, así que esa regla sigue fuera para Minecraft. Un mod compilado contra las clases del servidor sí la tiene ([Mixins sobre clases del servidor](#mixins-sobre-clases-del-servidor)): Minecraft no se compila entonces.

## Mixins

El compilador general teje los Mixins de un mod antes de leer las clases, como haría Mixin al cargarlas. Lee `fabric.mod.json`, luego cada configuración que nombra (salvo las de cliente), y toma de `mixins`, `server` y `common` las clases que se aplican. Los campos y métodos de un mixin pasan a su objetivo, y las referencias al mixin pasan a ser referencias al objetivo. En esta primera entrega se tejen:

- `@Shadow`, que usa el miembro del objetivo;
- `@Unique` y los métodos sin anotación, que se añaden;
- `@Overwrite`, que sustituye el método;
- `@Inject` en `HEAD`, `RETURN` y `TAIL`, con `cancellable`, `CallbackInfo` y `CallbackInfoReturnable`;
- las interfaces de acceso, con `@Accessor` (lectura y escritura, de instancia y estáticos) e `@Invoker`, que el objetivo pasa a implementar.

La inyección crea el *callback* con el nombre del método y llama al manejador con los argumentos. Si se puede cancelar y el manejador cancela, devuelve el valor del *callback* sin seguir. En `RETURN` y `TAIL`, el *callback* recibe el valor que se iba a devolver. Al insertar código se renumeran los desplazamientos y se recalculan los saltos y la tabla de excepciones. Un salto a la instrucción donde se inyecta llega al código insertado antes de ella, como las etiquetas de Mixin.

`CallbackInfo`, `CallbackInfoReturnable`, `Cancellable` y `CancellationException` son clases propias del compilador con la API pública de Mixin (`src/aot/jdk/org/spongepowered/…`). Un `cancel()` de un *callback* que no se puede cancelar lanza `CancellationException`, y `getReturnValueI()` devuelve 0 sin valor, como en Mixin. Para que puedan guardar el valor de retorno, las clases simples aceptan campos `Object`.

Un mixin que usa algo más deja sin compilar todos los métodos de su objetivo, que dan el estado 11 a quien los llame. Así nada se ejecuta como en vanilla cuando el mod lo cambia. Ese algo más puede ser `@Redirect`, `@WrapOperation`, `@Modify*`, otro `@At`, `locals`, varios objetivos, un constructor propio o un `<clinit>`. `tests/fixtures/general-aot-mixins` es un mod con un `Counter` y sus mixins. `weaves_mixins_like_mixin` comprueba la cancelación en `HEAD`, el valor de `RETURN`, `TAIL` con `@Shadow` y `@Unique`, `@Accessor`, `@Invoker`, y un `@Redirect` rechazado. Los valores esperados siguen la semántica de Mixin, porque el oráculo no aplica Mixins. La segunda entrega teje los inyectores sobre llamadas y retornos:

- `@Inject` en `INVOKE`, antes o después de la llamada (`shift = AFTER`);
- `@Redirect` de una llamada;
- `@ModifyArg` de uno de sus argumentos, por índice o por tipo, con el manejador que recibe uno o todos;
- `@ModifyExpressionValue` de su resultado;
- `@ModifyReturnValue` en `RETURN` y `TAIL`.

`ordinal` elige una de las llamadas que coinciden. El manejador puede recibir además los parámetros del método objetivo, como en MixinExtras. Para estos inyectores, los operandos de la llamada se guardan en variables locales nuevas y se vuelven a cargar alrededor del manejador. El código que va después de una llamada no lo recorre un salto a la instrucción siguiente. Un `@Redirect` sustituye la instrucción. `Shop.java` y `ShopMixin` lo prueban y `@ModifyVariable` sigue rechazado. `@WrapOperation` sustituye la llamada por el manejador, que recibe sus operandos, con el receptor primero en una llamada de instancia, y un `Operation` que ejecuta la original. cafebabe no deja crear clases desde cero, así que cada llamada envuelta copia una plantilla propia (`pumpkin/mixin/OperationTemplate`), le da un nombre único y sustituye su `call(Object...)`: saca cada operando del array, lo convierte o lo desempaqueta, hace la llamada original y empaqueta el resultado. `Shop.wrapped` y `Counter.triple` lo prueban con una llamada estática y otra de instancia. La tercera entrega añade:

- **`@WrapMethod`:** el cuerpo pasa a `wrapped$original$<nombre>`, y el método llama al manejador con sus argumentos y un `Operation` que ejecuta ese cuerpo con los argumentos que recibe `call`. En un método de instancia, el `Operation` guarda el receptor en un campo que se añade a su copia de la plantilla.
- **`@WrapWithCondition`:** la llamada, que no devuelve nada, solo se ejecuta si el manejador devuelve `true`.
- **`@ModifyVariable` en `HEAD`:** sustituye un parámetro por el resultado del manejador. El parámetro se elige por `index` (la ranura local, como en Mixin), por `ordinal` entre los del tipo del manejador o por ser el único de ese tipo.
- **Marcadores:** `@Mutable`, `@Final` y `@Dynamic` se aceptan, porque no cambian nada.

`Shop.quoted` y `Counter.scaled` prueban `@WrapMethod`, estático y de instancia, y `Shop.recorded` y `Shop.adjusted` prueban los otros dos. `@ModifyConstant` sigue rechazado.

### Referencia con Mixin real

`benchmarks/general_aot/mixin_reference.sh` compara el tejido con el Mixin de verdad. Compila el mod de prueba, lo compila también a código nativo, genera sus casos y arranca un servidor Fabric 26.3 aislado con solo ese mod. El servidor usa las bibliotecas de `fabric-oracle`, Fabric Loader 0.20.1, Mixin 0.8.7 y MixinExtras 0.5.5, y Knot aplica los mixins al cargar las clases. Su punto de entrada `fixture.mixin.Reference` ejecuta los casos con el formato del oráculo y el script compara los dos resultados. Los cinco métodos de `Entry` que cubren todos los inyectores coinciden en 232 casos. `guarded` queda fuera porque su `@ModifyConstant` no tiene objetivo y Mixin real fallaría al cargar la clase. El único descarte nativo es `resets` con cuentas enormes, de 65 535 a 2³¹. Cada vuelta crea un `CallbackInfo` en el área de la llamada, que se llena: la JVM termina porque recoge la basura, y el módulo da «área llena».

Con un mod real, Lithium 0.26.4 (sin cambiar su JAR), Minecraft se compila con Lithium como biblioteca y el compilador teje sus Mixins. Lithium declara 273 en `lithium.mixins.json`. Los que usan lo que aún no se teje rechazan su objetivo, y esos métodos dan el estado 11:

- constructor propio: 52;
- inicializador estático: 11;
- `@At` en `NEW`, `FIELD`, `INVOKE_ASSIGN`, `CONSTANT` o expresiones de MixinExtras;
- `@ModifyReceiver` e `@Intrinsic`.

`MthMixin` sustituye `Mth.sin` y `Mth.cos` con `@Overwrite` por la tabla de `CompactSineLUT`, e inyecta en `Mth.<clinit>`. El mismo `Reference`, ahora genérico para cualquier clase, ejecuta en un servidor Fabric con Lithium instalado los 107 métodos exportados de `Mth`. Coinciden los 99 que la JVM ejecuta, en 4732 casos, también `sin` y `cos`. La tabla de Lithium está hecha para dar los mismos valores que la de vanilla. El ensayo encontró un error del tejido: un selector como `name(Ljava/lang/String;)V` perdía el nombre, porque el propietario se separaba por el último `;` del descriptor.

El inicializador estático de un mixin, si es código lineal, se añade antes de cada `return` del `<clinit>` del objetivo, o pasa a ser su `<clinit>` si no tiene. En la referencia, Mixin real no llevó al constructor del objetivo el inicializador de un campo `@Unique` de instancia, según su bytecode exportado con `-Dmixin.debug.export`. Así que un mixin cuyo constructor hace algo más que llamar a su superclase sigue rechazando su objetivo. Con Lithium, los rechazos por inicializador estático bajan de 11 a 1. Los métodos que añade el tejido (manejadores, `@Unique` y el cuerpo movido por `@WrapMethod`) no son puntos de entrada, porque no forman parte de la API de la clase y Mixin real les da otros nombres. Los `@Overwrite` sí lo son. Con eso coinciden con Mixin real 16 métodos del mod de prueba, en 760 casos.

Quedan `@ModifyVariable` fuera de `HEAD`, `@ModifyConstant`, `@ModifyReceiver`, las expresiones de MixinExtras y el `accessWidener`.

En CommandWhitelist se exportan 85 métodos y coinciden 44, frente a 89 y 48. Con los campos `Object`, clases de Adventure, la biblioteca incluida en el plugin, pasan a ser simples e implementan interfaces que antes se trataban como del servidor. Los métodos que recibían esos objetos ya no se exportan como objetos del servidor, que es lo correcto, porque en el plugin real esos objetos vienen de la biblioteca. Minecraft sigue con 926 exportados y 542 idénticos.

## Mixins sobre clases del servidor

Un Mixin cuyo objetivo no está entre las clases compiladas, como las de Minecraft en un mod, ya no se descarta. Es un Mixin del servidor: sigue siendo una clase propia, alojada en su objetivo, y sus manejadores `@Inject` se compilan con `this` como objeto del servidor. Los campos que añade al objetivo y sus interfaces, como `IServerLevel` de `ServerLevel`, son del servidor, y `CallbackInfo` y `CallbackInfoReturnable` también, porque el servidor los crea en el punto de inyección. `server_injections` lista cada inyección con su objetivo, método, punto y manejador. El servidor llama al manejador en el gancho de ese punto, y una inyección sin gancho detiene el JAR con su nombre.

El perfil acepta un JAR de este tipo cuando el resto de su código es un inicializador que no hace nada y todas sus inyecciones tienen gancho (`verify_code_mod`). El inicializador estático de la clase puede crear *loggers* de log4j y guardar constantes enteras; se compila en el módulo y se ejecuta en el primer uso. Los ganchos son los de Alternate Current 1.9.0:

- en `RedstoneWireBlock`, la cabeza de `updatePowerStrength` y de `neighborChanged`, y la llamada a `updatePowerStrength` dentro de `onPlace` y de `affectNeighborsAfterRemoval`;
- el final del constructor de `ServerLevel`;
- la cabeza de `MinecraftServer.saveAllChunks`, que en Pumpkin es `/save-all`, con los argumentos `(true, false, true)`, y el cierre, con `(false, true, true)`;
- la llamada a `setConsumer` del constructor de `Commands`, donde el mod registra sus comandos;
- `ExperimentalRedstoneUtils.initialOrientation`, que nunca se alcanza: sin los experimentos de redstone, que Pumpkin no tiene, las orientaciones de vanilla son `null`.

El parche `fabric-server-mixin-hooks` añade al motor `WIRE_HOOKS` y `SAVE_HOOKS` en esos puntos. También añade a `World` la escritura de `LevelChunkSection.setBlockState`, sin efectos, el `blockChanged` de `ServerChunkCache` y el `InstantNeighborUpdater` de vanilla, que avisa al vecino y actualiza su forma en el acto, no en la cola.

El frontend amplía lo que compila contra las clases del servidor:

- Toda clase de `net/minecraft` o `com/mojang` que el JAR nombra sin definirla es del servidor, como lo eran las de `MINECRAFT_HOST`. También lo son los archivos del JDK (`Path`, `Files` y los lectores y escritores con búfer), los *loggers* de log4j y SLF4J y `CompletableFuture`.
- Una clase simple puede tener campos de cualquier tipo de referencia. Minecraft no se compila en ese caso, así que no reaparece la explosión de la sección anterior.
- Las clases simples del JAR, `Comparable` y las lambdas de `Predicate`, `Supplier` y `Function` cruzan al servidor como palabras del módulo, y un método estático que devuelve un objeto del servidor se exporta.
- `lambdas.tsv` da el método estático al que llama cada lambda y cuántos valores captura. Con eso el servidor ejecuta una lambda que el módulo le pasa (`run_lambda`) y guarda el destino de una que no captura nada (`lambda_target`).
- Un mod compilado contra las clases del servidor recibe los modelos de biblioteca de `jdk/library`: `AbstractQueue`, `Arrays.fill` y el `Long2ObjectOpenHashMap` de fastutil con su interfaz y `fastIterator`. El mapa usa direccionamiento abierto con `HashCommon.mix`, como fastutil. Sobre el `HashMap` del frontend, las claves de `BlockPos.asLong` de una misma altura caían en un solo cubo, que a partir de 64 entradas habría que convertir en árbol. `benchmarks/general_aot/models/MapCheck.java` compara el modelo con `java.util.HashMap` en 600 000 operaciones aleatorias.
- `String.split` acepta una expresión de un solo carácter literal: el camino rápido del JDK y la clase `[c]`. `Boolean.parseBoolean` y `String.format` con `%s` de cadenas, `%%` y `%n` van al runtime de cadenas, y cualquier otra conversión da el estado 11.
- El `valueOf(String)` que javac escribe en cada enum llama a `Enum.valueOf(C.class, name)`, que necesita reflexión. Se reescribe como una búsqueda en `$VALUES` con las excepciones del JDK.
- Con `PUMPKIN_AOT_TRACE` el compilador escribe cada operación que compila al estado 11, cada método rechazado y cada clase que no puede inicializarse. Con `all`, también los candidatos y los alcanzables.

En el runtime, una llamada que el servidor hace desde una ranura, durante otra llamada del mismo hilo, usa la arena de la exterior (`<símbolo>_in`). Así un objeto de la llamada interior puede quedar en uno de la exterior. Las cadenas y los arrays que construye el servidor viven hasta el final de la llamada exterior y son de cada hilo, porque los hilos de simulación de Pumpkin corren en paralelo. `integer` da al módulo sus `Integer` en caché, y `object_array` un array de objetos del servidor, como el de `getSections`.

El anfitrión `server_mixins` sirve las ranuras de Alternate Current sobre los objetos de Pumpkin. Las direcciones, los bloques, los estados de bloque y las claves de dimensión son constantes del proceso con un solo *handle*, porque los estáticos del módulo las guardan y `==` es la identidad de Java. Los demás objetos viven hasta el final de la llamada exterior. Las señales y la conducción son las del cable propio de Pumpkin, y los indicadores de actualización de vanilla se traducen a los de Pumpkin. El `WireHandler` de cada nivel se crea la primera vez que una llamada lo lee, con el manejador del constructor de `ServerLevel`, y dura esa llamada exterior. Entre dos actualizaciones el mod solo conserva su configuración, que el constructor vuelve a leer del archivo. Por eso un comando que la cambia se ejecuta junto con un guardado, en la misma arena, y el archivo se escribe en ese momento, no en el siguiente `/save-all` como en vanilla.

El comando `/alternatecurrent` se traduce del árbol de Brigadier que el mod construye con ranuras del servidor. Sus literales y su argumento `word` pasan a nodos de Pumpkin. `requires`, `executes` y `suggests` ejecutan las lambdas compiladas del mod, y `sendSuccess` ejecuta la del mensaje solo si la fuente lo recibe. `PermissionSet.hasPermission` compara el nivel de operador, y la consola tiene todos.

`wire.py` compara Alternate Current en Fabric 26.3 con Fabric API 0.166.2 y en Pumpkin por `run-content-aot`, sin cliente, en frío y con la caché caliente:

- una línea de 15 cables desde un bloque de redstone, y otra vez al quitarlo;
- una palanca, una cruz de diez cables y dos lámparas, encendida y apagada;
- un cable que sube un bloque;
- una línea que se corta en medio;
- el comando con todas sus respuestas, una línea con el cable de vanilla mientras el mod está apagado, otra con el orden `vertical_first_inward` y el archivo `alternate-current.conf` tras `/save-all`.

Coinciden los 140 valores en los dos arranques: las potencias de cada cable, las lámparas, las siete respuestas del comando, que vuelven a leer el archivo, y su contenido, `enabled=true` y `update-order=vertical_first_inward`. Ningún manejador termina con un estado distinto de 0. Con el mod apagado, Pumpkin vuelve a su cable nativo, como Fabric al de vanilla.

Las ampliaciones solo valen contra los tipos de Minecraft, así que Minecraft no cambia. Compilado con joml, sigue con 926 exportados y sus 556 métodos coinciden con la JVM en los mismos 25 294 casos. The Flatworld solo gana exportaciones y ranuras, y sus `fallOn` y `useWithoutItem` siguen compilados. Las pruebas de los Mixins tejidos, los objetos, la biblioteca y `Mth` siguen pasando.

Quedan fuera el perfilador de depuración del mod (`ACProfiler`, cuyo inicializador de interfaz no se compila), el error de `updateOrder` con un orden que no existe (lanza una excepción del servidor) y las sugerencias que no sean de `SharedSuggestionProvider.suggest` con un `String[]`. La arena de una llamada exterior es de 1 MiB, así que una red mayor de lo que cabe da `ARENA_FULL`. La prueba no usa cliente, porque el mod solo actúa en el servidor. Desde Custom World Height, los comandos de un mod de código se ejecutan en la arena permanente (ver abajo); Alternate Current sigue coincidiendo en los 140 valores.

### Custom World Height

Custom World Height 1.0.0 cambia con un Mixin `DimensionType.minY()` y `height()`: el fondo es siempre Y=-64 y, si su configuración da una altura al Overworld, esa altura vale para todos los tipos de dimensión. Su inicializador lee `config/custom-world-height.json` con Gson y registra `/customworldheight <altura> <dimensión>` en el evento `CommandRegistrationCallback` de Fabric API. El comando rechaza una altura que no sea múltiplo de 16 con una `DynamicCommandExceptionType`, y si no, guarda la altura, que vale tras reiniciar.

Para que pase la traducción hacen falta, además de lo de Alternate Current:

- Los inicializadores `main` de un mod de código se compilan como métodos del objeto del servidor, porque una clase que implementa `ModInitializer` es del cargador, y el host los ejecuta al arrancar, antes de crear los niveles. Fabric Loader y Fabric API (`net/fabricmc`) son del servidor, como Minecraft.
- Las llamadas de los inicializadores y de los comandos se ejecutan en la arena permanente del módulo, la de los `<clinit>`. Así los mapas estáticos del mod guardan lo que esas llamadas crean, y los objetos del servidor que reciben en esa arena duran lo que el proceso. Nada se libera en ella, pero son llamadas raras.
- `DimensionType.minY` y `height` son ganchos que el host evalúa una vez por tipo vanilla después de los inicializadores. Su resultado pasa al rango de la dimensión, como el de un tipo de datos de Higher Heights, pero sin entorno que comparar y fuera de la huella que guarda el mundo. Vanilla lee los tipos del registro en cada arranque y el mundo no los guarda.
- Una referencia a un método del servidor, como `cir::setReturnValue`, pasa a un puente estático en la misma clase, como el que javac escribe para una lambda, y el puente llama por la tabla del servidor.
- Hay modelos de `Optional`, de `Map.putAll` (una llamada a `putAll` pasa a `pumpkin/library/Maps.putAll`) y del Gson que usa un mod de configuración: `GsonBuilder.setPrettyPrinting`, `toJson` de mapas, cadenas y números con los escapes HTML de Gson, `fromJson` de un objeto y `TypeToken`. `benchmarks/general_aot/models/GsonCheck.java` da la misma salida con el modelo y con Gson 2.14.0. `java.io.File`, `FileReader` y `FileWriter` son del servidor.
- El árbol de Brigadier admite argumentos `integer` y `dimension`, y una excepción que el mod lanza con `DynamicCommandExceptionType` es el error del comando: su mensaje, sin el contexto de la entrada, como lo informa Brigadier.

`cwh.py` arranca dos veces la misma instancia en Fabric 26.3 con Fabric API 0.166.2 y en Pumpkin por `run-content-aot`. En el primer arranque comprueba el error de `customworldheight 17 minecraft:overworld`, la respuesta de `customworldheight 512 minecraft:overworld`, que Y=400 sigue fuera del mundo y el JSON escrito. En el segundo, tras reiniciar, comprueba que se puede colocar y leer un bloque en Y=447, la nueva cima, y en Y=-64, pero no en Y=448 ni en Y=-65. Lo hace en un chunk nuevo y en uno guardado con la altura anterior. Comprueba también el Nether, que pasa a ir de -64 a 447. Coinciden los 21 valores en frío y con la caché caliente.

Queda fuera el error de una dimensión que no existe, que hace fallar el comando en vez de lanzar el `argument.dimension.invalid` de vanilla al código del mod.

### Disposición redirigida de las ciudades del End

Bigger Better End Cities sustituye con un `@Redirect` la llamada de `EndCityStructure.generatePieces` a `EndCityPieces.startHouseTower`, que dispone las piezas de una ciudad. Su manejador recibe además el `GenerationContext` de la estructura con un `@Local(argsOnly = true)` de MixinExtras. Para que un mod así actúe en Pumpkin:

- Un `@Redirect` de una llamada simple (sin `ordinal` ni `shift`) en una clase del servidor es una inyección más, con el punto `REDIRECT` y la llamada. Su manejador lleva los argumentos de la llamada, sin *callback*, y la tabla de ganchos lo comprueba así.
- El parche `fabric-server-mixin-hooks.patch` añade `END_CITY_LAYOUT` a `EndCityGenerator`: si está, la disposición de la ciudad sale de él en vez de `EndCityLayout::create`, con el origen, la rotación, el aleatorio de la estructura y la Y máxima de la dimensión. Una disposición sin piezas no coloca ciudad, como vanilla. `vanilla_layout` da la de vanilla, para un manejador que llama al método original.
- El host llama al manejador en el hilo de generación con objetos del servidor para la estructura, el gestor de plantillas, el origen, la rotación, el aleatorio y el contexto, y con una `ArrayList` del módulo para las piezas. Al terminar lee la lista. `java.util.List` cruza a los slots del servidor cuando se compila contra Minecraft, y `general_runtime` crea, lee y amplía listas del módulo (`array_list`, `read_list`, `list_push`).

`benchmarks/end_cities.py` compara con Fabric 26.3 un mod de prueba ([fuente](../../tests/fixtures/end-city-redirect), compilado contra `server-26.3.jar`, Sponge Mixin y MixinExtras) cuyo `@Redirect` llama al original solo para las ciudades con X ≥ 0 por debajo de la cima de la dimensión. Las tres búsquedas de `locate` dan lo mismo que en Fabric: la que empezaba junto a la ciudad de (-2192, 720) encuentra ahora la de (48, 2256). Las tres ciudades coinciden bloque a bloque en dos mundos nuevos y en el cuadrado de la ciudad quitada no hay bloques de ciudad en ninguno de los dos. El generador del mod, que crea sus propias piezas, está en [Bigger Better End Cities](#bigger-better-end-cities).

### Bigger Better End Cities

Bigger Better End Cities 1.1.3 redirige la disposición de las ciudades a su propio generador, `BiggerEndCityGenerator`. Crea sus piezas con `new EndCityPiece`, las encadena con `calculateConnectedPosition` y `move`, descarta las que chocan con `findCollisionPiece` y decide todo con el `RandomSource` de la estructura. Para que su disposición sea la de Fabric hace falta:

- **Slots del servidor.** `EndCityPiece` (construcción, caja, ajustes, posición de la plantilla, `move` y profundidad de generación), `findCollisionPiece`, `calculateConnectedPosition` con las rotaciones de vanilla alrededor del origen, `BoundingBox`, `Rotation.getRotated`, `BlockPos.rotate`, `SectionPos`, el `Pair` de DataFixerUpper y `RandomSource` sobre el aleatorio de la estructura. Están en `server_mixins/end_city.rs`. El parche da la caja de una pieza (`piece_box`) y añade al contexto de las estructuras `level_max_y`, la Y máxima del nivel que vanilla lee con `heightAccessor().getMaxY()`. El contexto solo tenía el rango del ruido, que en el End es de 128 bloques: con él, el generador veía 127 en vez de 255 y la disposición se separaba de la de Fabric en la pieza 26.
- **Llamadas a la biblioteca.** `addAll`, `removeIf`, `sort`, `Collections.swap`, `newSetFromMap`, `Comparator.comparingDouble`, el constructor de `ArrayList` que copia y la cadena `stream().mapToInt(...).sum()` pasan a modelos de `pumpkin/library`, en Java, como `Maps.putAll`. Hay un modelo de `IdentityHashMap`, que compara con `==`. Las referencias a métodos de clases del JDK sin modelo, como `Integer::intValue`, pasan a un puente estático, como las de clases del servidor. El frontend ya conoce las superinterfaces de las colecciones del JDK: sin ellas, una llamada a `Collection.add` sobre una clase que implementa `Set` se compilaba como la de `ArrayList` y leía otro objeto.
- **Cadenas y números.** `Integer.parseInt`, `Double.parseDouble`, `split(String, int)` con cualquier expresión literal y `StringBuilder.isEmpty` se compilan con la semántica del JDK. `parseInt` acepta los dígitos Unicode que acepta `Character.digit`. `parseDouble` sigue la gramática de `FloatingDecimal` y redondea con `strtod`. Un número mal escrito lanza `NumberFormatException`, un estado nuevo del runtime (17).
- **Configuración.** El inicializador escribe y lee `config/bigendcitiesmodconfig.properties` con `PrintWriter`, `Files.createFile`, `Scanner` y `Files.writeString` con `APPEND`, que son del servidor, igual que `System.out`. Un `CharSequence` que recibe el servidor se lee como cadena. Una clase del mod sin `hashCode` propio, como `CityShape` en las claves de un `LinkedHashMap`, recibe un hash de identidad. El de la JVM tampoco se puede reproducir, y el orden de un `LinkedHashMap` no depende de él.
- **Objetos del servidor en estáticos.** Los objetos del servidor que crea un `<clinit>` duran lo que el módulo, como los de los inicializadores: el módulo cuenta las inicializaciones en curso en `pumpkin_aot_initializing` y el host lo lee. Si no, `TOWER_BRIDGES` guardaba objetos de la primera llamada que desaparecían con ella.
- **Arena.** Una disposición de miles de piezas no cabía en la arena de 1 MiB de una llamada, que ahora es de 16 MiB: el sistema pone a cero sus páginas cuando se usan.
- **Listas del host.** La lista de piezas que el host da al manejador está en la arena de la llamada: la barrera de escritura rechaza que el código del módulo modifique un objeto de fuera de ella. Las disposiciones se calculan de una en una, porque el mundo genera estructuras en varios hilos y el módulo comparte sus inicializaciones y su arena permanente.

Comprobaciones con la JVM:

- `benchmarks/general_aot/models/NumbersCheck.java` y `numbers.py`: `parseInt`, `parseDouble`, `split` y `isEmpty` compilados coinciden con la JVM en 9095 casos, con signos, dígitos Unicode, desbordamientos, decimales hexadecimales, exponentes, sufijos y espacios.
- `CollectionsCheck.java`: los modelos coinciden con las clases del JDK en 400 rondas de operaciones aleatorias.
- `ModelsCheck.java` y `models.py`: los modelos compilados para un mod que nombra clases de Minecraft coinciden con la JVM en 117 casos.
- `tests/fixtures/bbec-layout-probe`: un mod de Fabric imprime cada disposición del generador. Con `PUMPKIN_AOT_TRACE`, el host imprime la suya en el mismo formato. Para la ciudad de (1072, 1008) las 107 piezas son iguales en plantilla, posición y rotación.

Resultado: `benchmarks/end_cities.py` con BBEC y Fabric API, por el perfil (`run-content-aot`, el arranque en caliente con el módulo de la caché y sin compilador), en cuadrados de 19 × 19 chunks. Las búsquedas de `locate` coinciden con Fabric. Las ciudades de (1072, 1008), (-2192, 720) y (688, -3104), de 9866, 8004 y 27 460 bloques de ciudad frente a 2243, 7533 y 7964 sin el mod, coinciden bloque a bloque en frío y en caliente, salvo una escalera de la segunda. Fabric la deja recta y Pumpkin conserva la forma `outer_right` de la plantilla: vanilla recalcula al colocar una pieza la forma de sus bloques según los vecinos (`updateFromNeighbourShapes`) y Pumpkin todavía no. Como sin el mod, también varían entre arranques algunos estandartes de pared cuyo soporte está en el chunk vecino y las plantas de coro.

### Configuración de Forge Config API Port

XP Tome y Large Ore Deposits declaran sus opciones con el `ModConfigSpec` de NeoForge que trae Forge Config API Port 26.3.1, con NightConfig en dos JAR anidados. El perfil acepta Forge Config API Port como una biblioteca fijada por su hash, como Filament o World Portal, y el resolutor comprueba sus JAR anidados. Su código no se compila: el host da la API en `server_mixins/forge_config.rs`.

- **El constructor de la especificación.** `ModConfigSpec.Builder` con `comment`, `push`, `pop`, `define` de booleanos, `defineInRange` de enteros y decimales (con las líneas ` Default:` y ` Range:` que añade NeoForge) y `configure`. Esta última ejecuta en la arena permanente el constructor del mod que recibe: lo llama un `<clinit>`, que guarda el objeto en un estático. `ConfigRegistry.register` carga al registrarla una configuración `STARTUP`, como hace Forge Config API Port en Fabric. Los getters (`getAsInt`, `getAsDouble`, `getAsBoolean`) leen lo cargado.
- **Lectura y corrección.** Se lee el TOML como `TomlParser`: los comentarios de antes de una clave y del final de su línea son su comentario. La corrección es la de `ModConfigSpec.correct`:
  - un valor que no pasa su opción se acota al límite que rebasa o vuelve a su valor por defecto;
  - los comentarios vuelven a los de la especificación;
  - las claves que faltan se añaden al final de su tabla y las desconocidas se quitan.
  Al corregir, se guarda la copia `nombre-1.toml.bak`, que rota hasta cinco. Un archivo que no se puede leer se copia y se vuelve a crear, y si existe se usa el de `defaultconfigs/`.
- **Escritura.** Se escribe como `TomlWriter`: tabuladores, `\n`, claves sin comillas cuando pueden ir así, un nivel solo con tablas y sin comentario se omite, y los decimales como `Double.toString`.
- **Frontend.** Las clases de Forge Config API Port, de NeoForge y el `Pair` de Commons Lang son del servidor cuando se compila contra Minecraft. Una referencia a un constructor del JAR (`Configuration::new`) pasa a un puente estático, y una lambda o un puente estático puede devolver un objeto del módulo al servidor.
- **Mod de código sin Mixins.** Un mod de código puede tener solo inicializadores.

`benchmarks/forge_config.py` arranca Fabric 26.3 y Pumpkin, por el perfil, con `tests/fixtures/fcap-config-probe`. Es la configuración de XP Tome, que imprime lo que lee. Hay nueve casos:
- archivo nuevo;
- valor válido;
- valor fuera de rango;
- clave que falta;
- texto en vez de número;
- comentario editado;
- clave desconocida;
- archivo que no se puede leer;
- comentario al final de la línea.

Los 33 archivos resultantes coinciden byte a byte: el TOML, las copias de seguridad y los valores leídos. Queda fuera la recarga cuando el archivo cambia con el servidor en marcha, que Forge Config API Port vigila con un `FileWatcher`, y los tipos `COMMON`, `CLIENT` y `SERVER`.

### Componentes de datos de mods

XP Tome define seis tipos de componente para su tomo: la experiencia guardada, el máximo, el porcentaje que devuelve y tres marcas. Cada uno lleva su códec (`ExtraCodecs.NON_NEGATIVE_INT`, `POSITIVE_INT`, `Codec.DOUBLE` con su validador y `Unit.CODEC`) y su códec de red (`VAR_INT`, `DOUBLE`, `StreamCodec.unit`). En Pumpkin, `DataComponent` es una enumeración que genera codegen, y los componentes de Tech Reborn y Farmer's Delight están escritos en ella. Para los que un mod define al arrancar:

- **El motor.** El parche `fabric-server-mixin-hooks.patch` añade 16 variantes `Mod0..Mod15` después de los componentes del perfil, en codegen y en el archivo generado. `pumpkin_data::mod_component` les asigna en tiempo de ejecución el nombre, la persistencia y el códec:
  - un `int` con su cota inferior, un `double` o `Unit`;
  - `to_name`, `try_from_name` y `is_persistent` los consultan;
  - el NBT es el de vanilla: `Int`, `Double` o un compuesto vacío, y acepta cualquier etiqueta numérica como `NbtOps`;
  - el hash es el de `HashOps`.

  En la red, un `int` va como `VarInt`, un `double` en 8 bytes y `Unit` sin nada. Sus identificadores de red van después de los del perfil, en el orden de registro, y la sincronización de registros de Fabric los envía.
- **Al leer un objeto guardado.** Un componente que no se puede decodificar, o de un tipo desconocido, se descarta con un aviso y el objeto conserva el resto, como con el resultado parcial de DataFixerUpper. Antes, Pumpkin perdía el objeto entero, también con componentes vanilla.
- **El host.** `server_mixins/components.rs` da `DataComponentType.builder()` con esos códecs y `Registry.register` en `BuiltInRegistries.DATA_COMPONENT_TYPE`. El validador del mod (`Codec.validate`) se ejecuta en cada valor que se decodifica, de una llamada al módulo en una llamada.
- **El frontend.** Una referencia a un método estático del JAR cuyos tipos primitivos difieren de los de la interfaz, como `validate(double)` pasado a un `Function<Double, DataResult>`, pasa a un puente con el tipo borrado de la interfaz. El puente desenvuelve los argumentos y envuelve el resultado, para que el servidor pueda ejecutarlo.

`benchmarks/mod_components.py` compara Fabric 26.3 y Pumpkin, por el perfil, con `tests/fixtures/mod-components-probe`, los seis tipos de XP Tome definidos como en XP Tome. Invoca libros:
- con los seis componentes;
- con `stored_xp` negativo;
- con texto en `max_xp`;
- con `retrieval_percentage` fuera del rango de su validador;
- con un componente desconocido.

Lee lo guardado, reinicia y lo vuelve a leer. Coinciden los 15 valores en frío y con caché. Un test del protocolo comprueba el códec de red y los identificadores. La red con un cliente la prueba la acción del tomo, en la sección siguiente.

### XP Tome

XP Tome 2.5.1 guarda experiencia en un tomo. Al usarlo agachado guarda la del jugador, y sin agacharse la devuelve. Los componentes del tomo cambian lo que hace: el máximo, el porcentaje que devuelve, devolver orbes, devolver o guardar solo un nivel. Un Mixin vacía el resultado del yunque cuando una de sus entradas es un tomo. Otro pasa la experiencia de los tomos anteriores a 1.20.5 a su componente con DataFixerUpper. El mod trae también una receta, una etiqueta de objetos y un avance. En Pumpkin, todo eso viene del bytecode del JAR:

- **El perfil.** Un mod de código que trae datos se compila como los demás mods de código, y sus datos se cargan como los de un JAR solo de datos. Antes, el perfil lo rechazaba porque las clases no cabían en el contrato de datos.
- **Los objetos del mod.** `XPTomeItem` y `OldXPTomeItem` extienden `Item`, así que sus objetos son del servidor (clases alojadas). El frontend ya compilaba sus métodos, pero no podía crear sus objetos. Ahora, si todos los constructores de una clase alojada solo llaman al de su superclase, `new XPTomeItem(properties)` es una llamada al servidor. El servidor crea el objeto y recuerda su clase. Una superclase del servidor ya no impide el `<clinit>` de la clase, porque el servidor ya la inicializó. Una llamada a un método que la clase alojada declara, como `addOrSpawnXPForPlayer`, ejecuta el método compilado, siempre que ninguna subclase alojada lo redefina. También va a las clases alojadas una llamada a una interfaz del JAR que solo implementan ellas. Es el caso de `Platform`, que implementa el inicializador de Fabric: llega a su método o al método por defecto de la interfaz. Una lambda puede capturar un objeto alojado, como la del Mixin del yunque.
- **Bibliotecas.** `Suppliers.memoize` de Guava pasa a un modelo, `pumpkin/library/Memoized`, y el `Supplier` de Guava, que solo extiende el de la JDK, pasa a ser el de la JDK. Un método del servidor que devuelve un `Optional`, como `BuiltInRegistries.REGISTRY.get(key)`, se llama a través de un puente. El servidor devuelve el valor o `null`, y el puente lo envuelve en el modelo de `Optional`.
- **El host.** `server_mixins/items.rs` da las claves de los registros, `Item.Properties` (tamaño de pila y componentes del mod) y el registro del objeto con sus componentes por defecto. El `use` compilado de la clase se ejecuta cuando el jugador usa el objeto. Lee y cambia la pila de la mano, el nivel y el progreso del jugador, el sonido, el orbe que añade y el resultado, incluida la pila por la que se cambia el objeto en la mano (`heldItemTransformedTo`).
- **El yunque.** El parche del motor llama, al final de `AnvilScreenHandler::create_result`, a un gancho que instala el host. El gancho ejecuta el manejador `RETURN` de `AnvilMenu.createResult` con las entradas, y el servidor aplica lo que el manejador fija: el resultado vacío, el coste y el número de objetos de reparación.
- **DataFixerUpper.** El gancho de `ItemStackComponentizationFix.fixItemStack` se acepta, pero nunca se ejecuta: Pumpkin no actualiza mundos anteriores a 26.3, así que vanilla tampoco llegaría a él.

`benchmarks/xp_tome.py` compara Fabric 26.3 y Pumpkin, por el perfil, con un cliente Fabric 26.3 en Xvfb que lleva XP Tome, Forge Config API Port y `tests/fixtures/xp-tome-client-probe`. La sonda usa el objeto, agachada o no, y renombra lo que tiene en la mano en un yunque. En el primer arranque:

- guarda y devuelve toda la experiencia;
- guarda solo hasta el nivel anterior, dos veces;
- devuelve hasta el nivel siguiente al 50 %, dos veces;
- guarda con un máximo de 50;
- devuelve al 50 %;
- devuelve en orbes;
- usa un tomo lleno;
- usa el libro antiguo `xp_book`, que pasa a ser un tomo;
- renombra un tomo, cuyo resultado queda vacío con coste 0, y un libro, que queda renombrado con coste 1.

Tras reiniciar sin JVM, lee el tomo guardado, guarda y devuelve otra vez. Se comparan el objeto de la mano y el nivel y los puntos del jugador. Coinciden 16 de 17 valores, en frío y con caché.

La diferencia está en los orbes. El tomo crea el mismo orbe de 100 puntos en los dos servidores, pero al recogerlo vanilla suma la experiencia en coma flotante (`giveExperiencePoints`) y queda en 7 niveles y 8 puntos. El motor de Pumpkin la suma en enteros y queda en 7 niveles y 9 puntos. Es la recogida de orbes del motor, no el código del tomo.

Quedan fuera:

- lo que solo hace el cliente: la descripción emergente, la barra, el brillo y la pestaña creativa;
- el brazo que vanilla mueve en el servidor con `SUCCESS_SERVER`;
- el total de experiencia de vanilla (`totalExperience`), que Pumpkin no guarda y que solo se ve en la pantalla de muerte.

### Flat Savanna

Flat Savanna 1.2.0 aplana las sabanas. No tiene Mixins: sus datos sustituyen `offset`, `factor`, `jaggedness` y `sloped_cheese` del Overworld vanilla y añaden dos funciones de densidad propias. Su inicializador escribe `config/flatsavanna.json` con Gson y, si `flattenSavannaPlateau` es `false`, registra con Fabric API un paquete integrado que conserva las mesetas. Depende de Architectury, aunque no usa ninguna de sus clases. En Pumpkin:

- **Architectury.** El JAR fijado por hash es una biblioteca del host. Su código de servidor solo lanza sus propios eventos, así que sin oyentes no hace nada. El perfil lo admite solo si ninguna clase de otro mod de la instancia nombra `dev/architectury/`; si alguna lo hace, rechaza la instancia.
- **Funciones de densidad grandes.** `offset` y `flat_amount` pesan 60 y 66 KiB; el límite de las funciones de densidad pasa de 16 a 128 KiB.
- **El Overworld vanilla con sustituciones.** Antes, una sustitución de una función de densidad del Overworld vanilla sin los ajustes de ruido del Overworld no llegaba al mundo: el motor seguía con su router compilado. Ahora el registro añade los ajustes vanilla `minecraft:overworld`, y el Overworld se compila desde ellos con las sustituciones. Para eso, el compilador de densidad tiene las funciones de cuevas y `final_density` de 26.3 y el operador `interval_select`. La búsqueda del punto de aparición sigue siendo la vanilla del motor, así que se rechaza una sustitución que llegue a las funciones de clima de `spawn_target`. Con los ajustes vanilla y sin sustituciones, el router compilado coincide con Fabric igual que el del motor: 6 369 de 6 400 columnas.
- **Gson sobre objetos del mod.** `Gson.fromJson(reader, FlatSavannaConfig.class)` y `toJson(config, writer)` usan la reflexión de Gson. El frontend escribe en cada clase del JAR que un `fromJson(reader, Clase.class)` nombra dos métodos: `gson$read`, que crea el objeto con su constructor sin argumentos y asigna los campos que trae el JSON, y `gson$fields`, que da sus campos en el orden de Gson para que el modelo los escriba. Gson deja fuera los campos `static`, `transient` y sintéticos, y también los nulos. Por ahora se admiten campos `boolean`, `int`, `long`, `float`, `double` y `String`, sin campos de superclases ni anotaciones de Gson. Con otra clase la llamada sigue en el modelo y se rechaza al ejecutarse.
- **El host.** Se añaden `LogUtils.getLogger`, `Path.getParent`, `Files.createDirectories` y `read()` sobre un `Files.newBufferedReader`.

`benchmarks/flat_savanna.py` compara la superficie del terreno columna a columna (el bloque más alto de piedra, tierra, arena, agua…, sin árboles ni plantas) en 5×5 chunks alrededor de las sabanas de la semilla 20261119. El mod cambia en Fabric 5 586 de las 6 400 columnas, con hasta 52 bloques menos. Pumpkin coincide con Fabric en 6 356 columnas en frío y en caliente, 5 570 de ellas entre las que el mod cambia. Sin el mod coinciden 6 367, y las diferencias que quedan son las mismas: lagos y discos de tierra junto a cuevas. `config/flatsavanna.json` es idéntico byte a byte al de Fabric, y el arranque en caliente lo lee con `fromJson`.

Queda fuera `flattenSavannaPlateau: false`. El paquete integrado de Fabric API (`ResourceManagerHelper.registerBuiltinResourcePack`) no tiene contrato todavía, así que con esa configuración el inicializador falla y Pumpkin no arranca.

### Formations

Formations 1.0.4 es la biblioteca de Formations Overworld y Formations Nether. Los dos paquetes son solo datos: su inicializador solo ejecuta generadores de recursos en un entorno de desarrollo. Las estructuras usan los tipos de la biblioteca: `formations:simple` (29 del Overworld y las 21 del Nether), `formations:pieced` (la fuente), el elemento `formations:single_pool_element` y seis procesadores propios. De sus Mixins, el plugin de Mixin solo aplica fuera del entorno de desarrollo `StructureTemplateMixin`, que ejecuta esos procesadores sobre todos los bloques de la plantilla antes que los de vanilla. El JAR fijado por hash es una biblioteca del host, que reproduce estos tipos en Rust. El plan va por etapas:

1. **Inicios de las estructuras.** Hecha. El parche del motor `fabric-structure-generators.patch` deja que el host dé el generador de una estructura dinámica (`install_custom_generators`), expone la colocación jigsaw desde una pieza inicial (`place_children`) y deja que un elemento lleve su propio `ground_level`. `formations.rs` reproduce `findGenerationPoint` de los dos tipos: el elemento al azar del grupo, una columna al azar del chunk, la rotación y la altura de `StructurePlacement`. Admite las nueve colocaciones de `StructurePlacement`, las subterráneas incluidas: buscan en la columna de ruido de cada esquina y del centro el hueco entre el suelo más alto y el techo más bajo, toman una altura al azar dentro y desde ella bajan o suben hasta el suelo, el techo, la lava o, en `underground_buried`, la roca maciza. `formations:pieced` sigue a Formations también en un detalle: el espacio permitido de las piezas hijas se calcula después de mover la pieza inicial, porque `BoundingBox.move` mueve la caja que la pieza comparte.
2. **Procesadores.** Hecha. `StructureTemplateMixin` los ejecuta en `processBlockInfos`, sobre todos los bloques de la plantilla y antes que los de vanilla, con el estado sin rotar y la posición en el mundo de cada bloque y los bloques originales de la plantilla. El parche del motor añade ese paso previo: `StructureProcessor::Custom`, `install_pre_pass` y la referencia del inicio, la posición de `StructureStart.placeInChunk` (la caja de la primera pieza, centro abajo) con el bioma generado allí, que `biome_replacements` lee. `formations_processors.rs` reproduce `biome_replacements`, `block_age`, `random_bed_color`, `random_plant_growth`, `fill_chiseled_bookshelves`, `fill_brewing_stands` y `respawn_anchor_charges`, cada uno con su aleatorio por posición (`StructurePlaceSettings.getRandom`). Como Formations, un procesador que lanza una excepción deja el bloque como estaba. La licencia de Formations es «All rights reserved», así que las 13 693 sustituciones de `biome_replacements` no están en el repositorio: el host las lee al arrancar del `<clinit>` del JAR fijado, con un lector que evalúa solo sus `Pair.of`, `List.of` y `addReplacements`. Da las mismas tablas que la JVM al ejecutar la clase. Los libros encantados usan el `enchantItem` de vanilla del motor, ahora público, y las pociones el orden del registro. El host da también `FabricLoader.isModLoaded` y `isDevelopmentEnvironment`, que el inicializador de los paquetes consulta.

   Al comparar apareció un fallo del motor que también afectaba a vanilla: los elementos con proyección `terrain_matching` no recibían el `GravityProcessor(WORLD_SURFACE_WG, -1)` que vanilla añade al final de sus procesadores, así que se colocaban planos. En una aldea de sabana vanilla (−480, 160) coinciden ahora con Fabric 6 397 de 6 416 bloques de la aldea, frente a 5 626 de 6 752 antes.
3. **Los paquetes reales.** Hecha. Formations Overworld y Formations Nether se generan con sus paquetes reales.

`benchmarks/formations.py strip` escribe una copia de Formations Overworld sin procesadores y sin código. Con ella, `/locate` desde 0,0 da las mismas posiciones que Fabric en las 23 estructuras que están a menos de 2000 bloques, en frío y en caliente. Las otras siete, a más de 3000, tardan más de cuatro minutos cada una con el host de depuración. En 3×3 chunks alrededor de siete inicios (los dos tipos y las dos colocaciones), el mod cambia en Fabric 11 407 bloques. Pumpkin tiene 11 219 iguales en frío y 11 208 en caliente, y entre los distintos no hay ningún bloque de estructura. Son menas, tierra bajo los árboles, fluidos y espeleotemas de la decoración. El grupo mayor son 62 menas de carbón junto a la fuente: Fabric conserva una veta que el relleno del terreno deja sin aire alrededor y Pumpkin no. Es el orden del motor entre ese relleno y la comprobación de aire de las menas, no Formations.

Con el paquete real de Formations Overworld y los ticks aleatorios desactivados (`random_tick_speed 0`, porque los cultivos, la tierra de cultivo y los brotes cambian con ellos), el mod cambia en Fabric 6 239 bloques alrededor de una torre de piedra, un agujero hobbit, una casita y un campo de cultivo. Pumpkin tiene 6 213 iguales en frío y 6 217 en caliente. El contenido de las seis librerías cinceladas y soportes de pociones, con sus libros encantados y pociones, es idéntico. En los siete inicios de la primera etapa coinciden 10 929 de 11 236 en frío y 10 957 en caliente. Entre los bloques distintos solo hay de estructura las camas. Formations saca su color de una lista con el orden de las claves de un mapa inmutable, que la JDK baraja en cada ejecución, así que en Fabric también cambia de una ejecución a otra. El resto son menas, tierra bajo los árboles y espeleotemas de la decoración.

Formations Nether usa `underground_surface` en 18 estructuras y `underground_on_lava`, `underground_ceiling` y `underground_buried` en una cada una. `/locate` desde 0,0 en el Nether da las mismas posiciones que Fabric en las 21, también la más lejana, a 1200 bloques. En 3×3 chunks alrededor de nueve inicios, con las cuatro colocaciones y el altar de anclas de reaparición, el mod cambia en Fabric 7 457 bloques, dejando fuera los hongos gigantes, que son los árboles del Nether y se decoran en paralelo como ellos. Pumpkin tiene 7 386 iguales en frío y 7 393 en caliente, y las cargas de las dos anclas coinciden. No difiere ningún bloque de estructura. Los 41 bloques de lava que fluye en Fabric y no en Pumpkin vienen de un fallo del motor: Pumpkin no programa el tick de los fluidos que coloca la generación, así que en toda la zona tiene 4 bloques de lava que fluye frente a los 1 130 de Fabric con el mod y los 1 350 sin él. El resto son menas de magma y de grava, del orden de la decoración.

### First Join Message y Collective

First Join Message 3.9 envía un mensaje al jugador que entra por primera vez en el mundo y, si se configura, lo difunde a todos. Su inicializador registra un `ServerEntityEvents.ENTITY_LOAD` de Fabric API, y su evento llama a la API de Collective 8.87, la biblioteca de los mods de Serilum. Su configuración es una clase de `DuskConfig`: campos estáticos con `@DuskConfig.Entry`, sus valores en el `<clinit>` y sus descripciones en `configMetaData`. El código del mod se compila desde el bytecode. Collective, fijado por hash en `worldgen-artifacts.lock`, es una biblioteca del host, como Architectury.

- **API de Collective.** Sus clases son del servidor para el compilador, como las de Forge Config API Port. El host sirve lo que el mod llama: `ShouldLoadCheck.shouldLoad`, `RegisterMod.register`, `DuskConfig.init`, `PlayerFunctions.isJoiningWorldForTheFirstTime` (la etiqueta `collective.firstJoin.<modid>` y la distancia al punto de aparición), `ColourFunctions.getById` y los `sendMessage` y `broadcastMessage` de texto con color. Si un mod usa otro miembro de Collective, la instalación lo rechaza con el miembro.
- **`DuskConfig`.** `dusk_config.rs` lee del bytecode las entradas de una clase de configuración: el tipo (`boolean`, `int` o `String`), `min`, `max`, `options` y `registry` de la anotación, el valor del `<clinit>` y la descripción de `configMetaData`. Evalúa solo esas operaciones y rechaza cualquier otra. El compilador cambia `DuskConfig.init(nombre, modid, C.class)` para que pase el nombre de la clase y añade a `C` un `dusk$set$<campo>` por entrada. Así el host, que carga y guarda el archivo, da a los estáticos del mod lo que leyó. Reproduce `DuskConfigFile.load` y `write`: la cabecera, la entrada `Enable <mod>`, las descripciones con el rango y las opciones, la corrección de valores con los adaptadores de Gson, el formato de `JsonWriter` con tabuladores y el orden de las claves. También reproduce los interruptores de `DuskConfigModToggles` con `disabledSerilumMods` y su caché `data/serilum/cache/config/mod_toggles.json`, y el `onConfigChanged` de cada escritura. La configuración propia de Collective se lee igual de su JAR. La licencia de los dos es «All Rights Reserved», así que sus textos (las descripciones, la cabecera y el archivo de idioma) no están en el repositorio: el host los lee del JAR.
- **`/collective`.** El host registra el comando con la ayuda, `config`, y `config <modid>` con `get`, `set`, `reset` y `reload`. Sus textos salen del `en_us.json` de Collective, como los da `TranslationResolver` a la consola.
- **`ENTITY_LOAD`.** El parche `fabric-server-mixin-hooks.patch` añade `PLAYER_LOADED_HOOK`, que el motor llama cuando el jugador que entra ya está en su nivel, después del mensaje de entrada. Es el sitio de `ServerLevel.addNewPlayer` en vanilla. Allí el host llama a los callbacks del mod. First Join Message solo actúa la primera vez, por la etiqueta, así que el reingreso, la reaparición y el cambio de dimensión, que también disparan `ENTITY_LOAD` en Fabric, no cambian nada.
- **`String.replace(CharSequence, CharSequence)`.** El runtime de cadenas la tiene ahora como la JDK, con el objetivo vacío y `NullPointerException`, para cadenas; `StringOps.java` la compara con la JVM.

`benchmarks/first_join_message.py` arranca tres veces la misma instancia en Fabric 26.3 con Fabric API 0.166.2 y en Pumpkin por `run-content-aot`. En cada entrada se conecta un cliente Fabric 26.3 con los mismos mods.

1. En el primer arranque comprueba `/collective` y `/collective config firstjoinmessage`, la primera entrada de un jugador y su reingreso, y `set` del mensaje de difusión (`Welcome %s, %s!`), de su color y de un color fuera de rango. Después entra un segundo jugador por primera vez.
2. Antes del segundo arranque cambia el archivo a mano: otro mensaje, un color que no es un número y una clave borrada. Entra un tercer jugador y vuelve el primero.
3. Antes del tercero pone `Enable First Join Message` en `false`. Entra un cuarto jugador.

En cada paso se comparan el chat del cliente, las etiquetas del jugador y la respuesta del comando, y tras cada arranque los dos archivos de configuración y la caché de interruptores. Coinciden los 24 valores. Pumpkin arranca el segundo y el tercero con la caché del módulo caliente. El cliente no registra el color de un mensaje, así que el color solo se comprueba en el código. Pumpkin envía también al jugador que entra su propio mensaje de entrada, que vanilla difunde antes de añadirlo a la lista; es del motor y el arnés no lo compara.

Quedan fuera los enlaces clicables de un mensaje con `http` o `www.`, que el host envía como texto; `/collective reset headcache`, solo para jugadores, y la caché de cabezas que limpia; y los demás rasgos de Collective, que solo actúan para otros mods de Serilum. También quedan fuera su comprobación de actualizaciones y la descarga de traducciones, que van a la red.

### Ore Growth

Ore Growth 1.2.0 hace crecer cristales en las menas: el tick aleatorio de una mena con receta pone un cristal en una cara al aire, el cristal sube de etapa con sus propios ticks y, al romperse, suelta lo que la receta da a su etapa. Depende de Core Lib 1.1.26d y Config Lib 1.1.8a, de SuperMartijn642. Los tres JAR, fijados por hash, son bibliotecas del host, que reproduce lo que hacen en un servidor:

- **Configuración.** `config_lib.rs` evalúa el `<clinit>` de `OreGrowthConfig` (sus `comment` y `define`) y lee de Config Lib las pistas de cada tipo. El host hace lo de `ModConfig.initialize`: lee cada valor, pone el valor por defecto si falta, tiene otro tipo o se sale del rango, y escribe el archivo entero con comentarios y pistas. Las licencias son «All rights reserved», así que los textos salen de los JAR.
- **Recetas.** Las 135 de `data/oregrowth/recipe`, con las condiciones de Core Lib (`conditional`, `not`, `mod_loaded`) y `oregrowth:default_recipes`, que sigue a `enableRecipes`. Una receta que falla al leerse se omite, como en el gestor de recetas. En la instancia quedan 11 recetas sobre 19 bloques base.
- **Bloques.** `ore_growth` y `complete_ore_growth` se registran con sus seis propiedades y 1920 estados en el orden de vanilla, con sus objetos. Su comportamiento reproduce `randomTick` (crecer o pasar a completo), `updateShape` (las propiedades de la herramienta de la base o aire sin ella), `getStateForPlacement`, `canSurvive`, la salida de comparador y `getDrops`.
- **Motor.** El parche `fabric-ore-growth-hooks.patch` añade tres ganchos y un mapa. `EXTRA_RANDOM_TICKS` son los estados que el host hace aleatorios, como el Mixin de `isRandomlyTicking` hace con las menas de una receta. `RANDOM_TICK_HOOK` va a la cabeza del tick aleatorio, donde el Mixin inyecta `trySpawnOreGrowth`. `BLOCK_DROPS_HOOK` da el botín de un bloque como un `getDrops` propio. Un mapa de comportamientos enteros lleva todos los ganchos de un bloque dinámico al del host, no solo el uso.

`benchmarks/ore_growth.py` compara Fabric 26.3 y Pumpkin en un arranque, leyendo los estados del chunk guardado, porque los comandos solo conocen las propiedades de vanilla:

- el estado de un cristal sobre doce bases, tras una actualización de forma;
- el cristal que se rompe al cambiar su base;
- el único objeto que suelta `setblock … destroy` en cuatro etapas con un solo botín seguro;
- los cristales que los ticks aleatorios hacen crecer en una plataforma de mena de hierro.

Como el número de estos depende del azar, se compara que crecen, que alguno llega a completo y que cada uno mira a su mena con las propiedades de ella. Coinciden los 22 valores. El archivo de configuración es idéntico byte a byte.

Quedan para una segunda etapa la herramienta correcta y la velocidad de rotura de un cristal, que salen de su base, y las etiquetas por estado de `TypedInstance`. También quedan los ganchos de `ServerPlayerGameMode`: romper la base rompe sus cristales con su botín. Faltan el pistón, el paquete que sincroniza las recetas con el cliente del mod y la forma y el desplazamiento de cada estado, que el registro da por bloque. Tampoco se ha comprobado con un cliente Fabric.

### Repurposed Structures

Repurposed Structures 7.8.4 añade 193 estructuras con variantes de las vanilla. Su JAR y el de MidnightLib 1.10.0, su biblioteca de configuración, están fijados por hash. El host reproduce su código y sus datos se cargan como los de un JAR de datos. La primera etapa son sus dos tipos jigsaw, `generic_jigsaw_structure` (69) y `generic_nether_jigsaw_structure` (19), que `repurposed.rs` porta de sus fuentes (LGPL-3.0):

- **Comprobaciones.** `extraSpawningChecks` tiene el radio de biomas por chunk en el cuarto de la altura proyectada, el líquido de la columna (lee el bloque sobre el fondo, como el mod), y la altura del terreno en un radio con su rango y su `y_allowance`.
- **Ensamblado.** `PieceLimitedJigsawManager` tiene su aleatorio de estructura grande, la pieza inicial sobre el mapa de alturas y su bioma, y los 40 intentos hasta tener las piezas obligatorias de `rs_pieces_spawn_counts`. Hace una cola de piezas con su `BoxOctree`, que una lista de cajas responde igual, sus máximos por pieza, `pools_that_ignore_boundaries`, el arreglo de las cajas bajas y las uniones. Las piezas obligatorias se recorren en el orden del `HashMap` de Java, que se calcula del `hashCode` de `Identifier`.
- **Ajustes.** El centrado, los tres enterramientos (`LOWEST_CORNER`, `AVERAGE_LAND`, `LOWEST_SIDE`, con el `minYAllowed` que el mod lee bajo `maxYAllowed`) y la búsqueda de tierra más alta o más baja del Nether con su `ledge_offset_y`.
- **Datos.** El elemento `legacy_ocean_bottom_single_pool_element` se apoya en el fondo del mar. Su colocación `advanced_random_spread` lleva su distancia mínima al origen y su `super_exclusion_zone`. El Mixin de `StructureTemplatePool` sube el límite de peso a 5000 cuando el mod está. En las etiquetas, `fabric:remove` de Fabric API se aplica en las de biomas, y `remove`, de NeoForge, se ignora como hace el códec vanilla. Las etiquetas de conjuntos de estructuras también se aceptan.
- **Motor.** El parche `fabric-repurposed-structures.patch` añade los extras de colocación y pasa a los generadores propios la prueba de bioma de la estructura.
- **MidnightLib.** `midnight_config.rs` lee del bytecode las entradas `@Entry` de la clase de configuración y su `init`. El host lee `config/<modid>.json` como Gson y lo reescribe cuando falla. También registra `/midnightconfig <modid> <campo> [valor]` con sus respuestas.

`benchmarks/repurposed_structures.py strip` deja en dos copias del mod solo esas estructuras, sus conjuntos y sus pools, con los procesadores vacíos y sin elementos de rasgo. La copia de Fabric conserva el código, la de Pumpkin solo datos. Con ellas, `locate` desde el origen da en Pumpkin el mismo sitio que en Fabric en las 69 del Overworld y las 19 del Nether. En una de las 69, la respuesta de Fabric depende de los `locate` anteriores de la misma sesión, por su caché de comprobaciones; sola, coincide. Alrededor de seis inicios del Overworld (avanzada, iglú, pirámide, cabaña de bruja y dos aldeas), en frío y en caliente, coinciden 9 437 de los 9 775 bloques que el mod cambia, sin contar el terreno. De la diferencia, 316 son una mina vanilla y lagos que el mod quita de sus estructuras con Mixins sobre rasgos, de la tercera etapa. Lo demás son 30 columnas de burbujas y 16 caminos de tierra. Alrededor de seis inicios del Nether (templo, pirámide, ruinas, aldea carmesí y dos campamentos) coinciden los 7 287 bloques de estructura, en frío y en caliente; el resto de la diferencia es la decoración del Nether, que Pumpkin coloca en paralelo.

La segunda etapa son sus 27 procesadores y sus tres pruebas de reglas, que `repurposed_processors.rs` ejecuta en el host:

- **Motor.** El parche añade una pasada por bloque para los procesadores propios. Recibe el colocador del chunk, el índice del procesador en la lista, si el elemento es heredado, la posición en la plantilla, la de la pieza, la semilla y la caja del chunk. También añade una pasada de `finalizeProcessing` sobre los bloques procesados, el bioma y la altura en el colocador, y en las reglas vanilla la posición en la plantilla, `MatterPhaseRuleTest`, `PieceOriginAxisAlignedLinearPosRuleTest` y `YValuePosRuleTest`.
- **Procesadores.** Pilares, pilares hasta el suelo, cierre de fuentes de fluido y de aire, inundación, ruido OpenSimplex2F, reemplazos al azar con su semilla de `indexOf(this) + 1`, generadores con sus listas `rs_spawners`, corales, portales del End, setas forzadas, bloques flotantes, enredaderas, la superficie con su delegado y las listas de delegados finales. Como en 26.3, solo se procesan los bloques del chunk que se genera.
- **Hallazgos.** El `processBlock` de `SuperGravityProcessor` tiene los parámetros de 1.20 y ya no sobrescribe el de 26.3, así que en Fabric no hace nada; en Pumpkin tampoco. El ruido coincide bit a bit con la propia clase `OpenSimplex2F` del mod ejecutada en el JDK 25. Los estados de bloque de los datos siguen ahora el códec vanilla: una propiedad que el bloque no tiene se ignora, y un valor que no puede tomar (un `false` de JSON, por ejemplo) deja el valor por defecto.

Con los procesadores, alrededor de los mismos seis inicios coinciden 8 358 de los 8 705 bloques de estructura que el mod cambia, en frío, y 8 352 en caliente. La diferencia es casi entera la de la primera etapa: la mina vanilla y los lagos que quitan sus Mixins sobre rasgos. Quedan 19 caminos, 3 ladrillos infestados y 2 generadores. Las lecturas y escrituras en chunks vecinos, que la región de vanilla permite, se omiten, igual que los ticks programados.

La tercera etapa empieza por sus rasgos. El parche añade al motor rasgos y modificadores de colocación propios del host, que ven la región de generación (bloques, entidades de bloque, entidades, mapas de altura, bioma, ticks y `canSurvive` con las reglas de los bloques). También añade modificaciones de biomas con altas y bajas. `repurposed_features.rs` coloca `nbt_feature` y `nbt_dungeon` con el `placeInWorld` de vanilla: giro sobre el pivote, `processBlockInfos` y una semilla de botín del aleatorio del rasgo por contenedor. Conserva los fallos del mod: la segunda pasada vuelve a usar `processors` y no `post_processors`, y el bloque de botín queda sin agua. Coloca también sus cuatro modificadores y quince decoraciones de sus estructuras (enredaderas, cadenas, fuego, hierba, flores, plantas del Nether, coro, musgo colgante, setas de repisa…). Su `BiomeModifier` añade las 18 mazmorras y pozos a los biomas de sus etiquetas, en el orden de identificadores de Fabric API, y quita la sala de monstruos profunda de vanilla. En 81 chunks alrededor del origen, la mazmorra que genera Fabric coincide entera en Pumpkin, y Pumpkin no pone ninguna de más. Alrededor de los seis inicios coinciden 8 642 de 9 247 bloques de estructura con las decoraciones. Además de la mina vanilla, dos mazmorras caen en otro sitio, porque las cuevas y la decoración bajo tierra ya difieren entre Pumpkin y Fabric en esos chunks, con o sin el mod. Faltan la nieve en polvo, los corales, los montones submarinos, el selector por temperatura del océano, los rasgos de mobs, los bloques conectados, la rotura y los de las minas. Pumpkin tampoco lee aún los árboles con `random_spread_foliage_placer` ni `huge_fungus`, que algunos de sus elementos usan.

Las minas (`generic_mineshaft`) son la estructura genérica con su propio ajuste: sin centrar ni enterrar, bajan hasta 15 bloques bajo el terreno más bajo de cinco columnas, restando 1 en cada una como hace su código. Sus soportes (con las uniones de valla de vanilla), sus vagonetas con las entidades de la plantilla y la nieve en polvo, con el ruido sembrado con la semilla del mundo, también están en el host. El Mixin de `LocateCommand` amplía a 2000 regiones la búsqueda de las estructuras de su etiqueta `larger_locate_search`, con un gancho del motor para el radio. Así, las 12 minas dan en Pumpkin el mismo `locate` que en Fabric. Alrededor de cuatro minas coincide el 71 % de sus bloques (raíles, tablones, vallas, telarañas), entre el 58 % y el 96 % según la mina. En dos de ellas, una parte queda 2 o 4 bloques más arriba en Pumpkin. La caché de alturas del mod no distingue el tipo de mapa de alturas y depende del orden en que Fabric genera, y queda sin aislar si la diferencia viene de ahí o de la estimación de alturas del ruido.

Con las mansiones y los monumentos ya están todos sus tipos de estructura, las 119 del mod:

- **Mansiones.** El parche hace genérico el trazado de la mansión vanilla de Pumpkin: `lay_out_pooled_mansion` toma el prefijo de los pools del mod y entrega cada pieza al host según la traza, porque `saveJigsawPiece` saca del aleatorio la plantilla y los hijos entre pieza y pieza. Las habitaciones son pools por planta, sin número al azar, y las plantas altas usan `corridor_floor_high`. `repurposed_mansion.rs` coloca cada `MirroringSingleJigsawPiece` con su espejo, sus procesadores, la semilla de botín y las entidades. Conserva sus rarezas: los jigsaw de la pieza solo giran su estado, sin espejo ni orden de prioridad, la caja del hijo usa el giro de la pieza principal, y el hijo sale del pool de reserva. Su `afterPlace` levanta pilares de `foundation_block` hasta la tierra. El borde de cada plantilla une vallas, paneles y barrotes con sus vecinos, como `updateShapeAtEdge`; los muros quedan como vienen.
- **Monumentos.** El parche expone el grafo de habitaciones del monumento vanilla, que es el del mod. `repurposed_monument.rs` porta sus ocho encajes de habitación y sus aberturas, las cuatro esquinas del cuerpo y el giro del conjunto al final, con la caja de cada pieza calculada solo con ese giro, como hace el mod.
- **Otros tipos.** La ciudad y el barco del Nether y la fortaleza del End son la estructura genérica con una comprobación más: aire alrededor, aire o lava en la columna, o tierra gruesa en ocho puntos (restando 1 en cada uno, como su código). La mina del End empieza dentro de la isla. `analyzeLand` nunca guarda el grosor, que queda en `Integer.MAX_VALUE`, así que la altura de inicio es un número al azar de hasta 2³¹ y el ajuste baja luego el conjunto bajo la cima de la isla.

Con el paquete completo, `locate` da en Pumpkin el mismo sitio que en Fabric en las 9 mansiones, los 4 monumentos, la ciudad, el barco y la fortaleza del Nether, y la fortaleza y la mina del End. Alrededor de tres mansiones coinciden 140 126 de los 143 348 bloques que el mod cambia; el resto son muros en los bordes, escaleras y el terreno (minerales y cuevas) que ya difiere sin el mod. Alrededor de dos monumentos coinciden 8 444 de 8 501 bloques de estructura (39 esponjas mojadas, algunas escaleras y cofres); las agujas de hielo de alrededor cambian de sitio con el mod en los dos servidores, porque se mueve la semilla de la decoración. Pumpkin registra una vez el error de piezas obligatorias de una mina del End en un chunk que la búsqueda de Fabric no evalúa.

Con sus doce últimos rasgos el JAR real arranca. `repurposed_decor.rs` coloca sus mobs (esqueletos, jinete, esqueleto wither con arco, shulker y ahogado) como entidades con su equipo, sus atributos y los sorteos del aleatorio del rasgo, sin encantar el equipo; sus tres corales configurables con los bloques de sus etiquetas en orden; los montones submarinos; el selector por temperatura del océano, que vuelve a sembrar el aleatorio con la posición y coloca un rasgo colocado con un gancho nuevo del motor; los bloques conectados (vallas y muros); y la rotura, una veta como la de los minerales que abre aire o agua en sus fortalezas. Su tronco `thick_pale_oak_trunk_placer` pasa al motor por el parche. El perfil lee también `random_spread_foliage_placer`, `huge_fungus`, y en el botín `set_banner_pattern` y `set_firework_explosion`. El JAR de un *runtime* del host se lee ahora solo como datos, en el perfil y en el host. Con el JAR real en Fabric y en Pumpkin, alrededor de las tres mansiones coinciden 139 162 de los 140 901 bloques que el mod cambia en frío y 139 080 en caliente; el resto son muros, escaleras y el terreno. `locate` da lo mismo que con el paquete en mansiones, aldeas, monumentos y minas, y el registro no tiene errores.

Faltan sus Mixins sobre rasgos (lagos, geodas y otros que quita de sus estructuras), comprobar sus tratos de aldeanos y sus logros con un cliente, y `/midnightconfig` frente a Fabric.

### Large Ore Deposits y ForgeEndertech

Large Ore Deposits 26.3.0.0 (adlods) añade depósitos, geodas y vetas de mineral. Depende de ForgeEndertech 26.3.0.1, de Forge Config API Port y de Fabric API. adlods y ForgeEndertech tienen licencia CC-BY-ND-4.0, así que no hay ningún port a mano: los dos JAR se compilan juntos con el frontend general al instalar, en un solo módulo, y el host solo da ganchos y objetos genéricos del servidor. Sus inicializadores, su configuración `.cfg` y TOML, sus modificaciones de biomas, sus 31 comandos `/lods`, sus oyentes de Fabric API y sus tipos de rasgo corren compilados desde el bytecode.

- **Ganchos.** Los Mixins de los dos JAR sobre clases del servidor tienen cada uno su gancho en el motor, con la entrada de `SERVER_HOOKS` y la llamada del host. El parche `fabric-large-ore-deposits-hooks.patch` lleva los de generación: las vetas de `NoiseGeneratorSettings`, el predicado de `OCEAN_FLOOR_WG`, precalculado sobre todos los estados, y la descarga de chunks. `fabric-forgeendertech-hooks.patch` lleva los de ForgeEndertech:
  - el tick de `ItemEntity`;
  - el objeto que suelta un jugador;
  - el final del uso de un objeto;
  - el tick de inventario;
  - `isValidRepairItem` en el yunque (el gancho de `createResult` recibe además el inventario del jugador del menú, del que el host saca `AnvilMenu.player`);
  - el constructor de `ItemStack`, evaluado una vez por objeto al arrancar porque solo depende del objeto;
  - las actualizaciones de vecinos;
  - el bloque del pincel, en cada pasada. Para eso, el parche trae el cepillado de vanilla, que Pumpkin no tenía. `BrushItem.useOn` solo empieza el uso, y `onUseTick` da una pasada cada 10 ticks de uso sobre el bloque al que mira el jugador. `BrushableBlockEntity.brush` lleva la cuenta, la espera de 10 ticks, el estado `dusted`, el botín y el objeto que deja junto a la cara cepillada, y `checkReset` la va bajando en el tick del bloque. Pumpkin, también en upstream, contaba una pasada por clic de uso. Además, si el bloque no tenía botín, lo sacaba de una tabla de reserva, cosa que vanilla no hace;
  - la lectura y el guardado de los datos de estructura de un chunk, que van en sus datos propios;
  - `Util.shutdownExecutors` al parar.
- **Frontend.** Un `instanceof` de una clase del JAR que ni el módulo ni el servidor pueden crear es falso, y su `checkcast` solo deja pasar `null`. Lo mismo vale para una interfaz del JAR que no implementa ninguna clase, lambda, clase alojada ni Mixin. El de una clase alojada, cuyos objetos son del servidor, lo responde el host. Un campo estático de un tipo sin modelar vale `null` mientras nadie intente escribirlo. Toda escritura en él se rechaza y marca el campo, y una lectura posterior también se rechaza. Así, `RandomSupport.generateUniqueSeed` no da `null` tras un `<clinit>` rechazado. La cobertura de Minecraft sigue en 679 de 754 métodos, sin diferencias.
- **Rasgos.** Los rasgos del mod se colocan con su `Feature.place` compilado, sobre la región de generación.
- **`SavedData` en disco.** Los `SavedData` de un mod son modelos de biblioteca con un almacén por nivel (`server_mixins/saved_data.rs`). Al pedirlos por primera vez, el host lee `dimensions/<dim>/data/<ns>/<path>.dat` con el codec del tipo, o los crea con su constructor, siempre en el área permanente. `setDirty` avisa al host, que al parar escribe los datos sucios con el mismo formato que vanilla: NBT con gzip, `{data, DataVersion}`. El codec es el `RecordCodecBuilder` del mod: el host ejecuta su función y recoge los campos (`fieldOf`, `forGetter`, `group`, `apply`). Por ahora solo admite campos `CompoundTag.CODEC`. `ListTag` y `LongArrayTag` son objetos del host, y las llamadas a `List` y `Collection` sobre ellos van al servidor. Se guarda al parar, no en cada autoguardado.
- **Memoria del área permanente.** Los oyentes de eventos, la colocación de rasgos, la predicción de alturas y los ganchos del motor corren en un área permanente que se puede devolver (`GeneralModule::in_reclaimable_arena`). Al empezar, la cabecera del área anota una marca. Con la marca puesta, las barreras de escritura no rechazan: anotan que algo escapó cuando se escribe una referencia en un objeto anterior a la marca, o cualquier referencia en un estático. Los slots del host que guardan palabras del módulo llaman a `retain()`, que hace lo mismo. Si al acabar nada escapó, se ponen a cero los bytes de la llamada, el área vuelve a la marca, y el host suelta las constantes y los objetos que construyó para ella. Todo eso ocurre bajo el cerrojo del módulo: la primera versión medía las constantes fuera del cerrojo, y un hilo de generación perdía las suyas. Lo que sí escapa se queda entero, incluida la basura de esa llamada. `PUMPKIN_AOT_KEEP_ALL` desactiva la devolución para diagnosticar.
- **Hilos y cesión del módulo.** El módulo se ejecuta de un hilo en uno (`CALLS`). Pero una colocación de LOD puede tardar segundos: una geoda llega a 12 millones de llamadas al host. Con un cerrojo simple, el hilo del tick esperaba toda la colocación, y con un cliente el jugador apenas avanzaba. Ahora las colocaciones de rasgos corren con prioridad baja (`general_runtime::low_priority`). Un hilo de prioridad baja no toma el módulo mientras otro de prioridad alta lo espera. Tampoco lo toma en los 5 ms posteriores a una llamada de prioridad alta, porque el tick hace muchas llamadas cortas seguidas. Además, cede el módulo en cada llamada suya al servidor (`yield_to_others`) si un hilo de prioridad alta espera. No cede:
  - dentro de un `<clinit>`;
  - con un monitor tomado;
  - en `equals`, `hashCode`, `toString` o `compareTo`, que las colecciones del módulo llaman a mitad de un cambio.

  Al ceder, la ejecución reclamable en curso se conserva (`retain`), porque los objetos del otro hilo pueden quedar detrás en el área permanente. También aparta su profundidad de llamadas y la de `toString`, que son del módulo, y las recupera al volver. Sin esto, el otro hilo heredaba la profundidad del que esperaba y rechazaba llamadas por recursión excesiva: 3 766 colocaciones fallaron así en la primera prueba. Que el código del mod vea a otro hilo entre dos llamadas al servidor no cambia su semántica: en Fabric la generación ya corre en paralelo con el tick, sin cerrojo. Un límite: `ConcurrentHashMap` es un `HashMap` del módulo, y su `computeIfAbsent` es el de `Map`. Si la función llama al servidor y el hilo cede, otro hilo puede calcular el mismo valor, y el segundo `put` gana. No se corrompe nada, pero la JDK lo haría atómico.
- **Más frontend para LOD.**
  - Una clase del JAR que extiende `LinkedHashSet`, que es nativo, pasa a extender `pumpkin/library/LinkedHashSetBase`.
  - `ArrayDeque` es un modelo de biblioteca.
  - `String.format` y `formatted` van a `pumpkin/library/Formats`, que cubre `%s`, `%d`, `%f`, `%.Nf`, `%%` y `%n`, con 0 diferencias frente al JDK en 3 millones de casos.
  - `Collections.shuffle` sigue el algoritmo del JDK.
  - Las llamadas a `AbstractList` y `AbstractCollection` se tratan como llamadas a sus interfaces.
  - Los literales de clases del servidor responden a `isInstance` y `cast`.
  - Un método del servidor que devuelve `Stream` da sus elementos en un array, y el módulo hace el `ListStream`.
  - Los arrays de primitivos, `Stream`, `Optional` y `Collection` cruzan al host.
  - Un método nombrado por una referencia (`WorldTargets::load`) se exporta como cuerpo de lambda.
- **Subclases de `Random`.** Una llamada a `java.util.Random`, que el frontend ejecuta de forma nativa, sobre una clase del JAR que sobrescribe el método, como `RandomWrapper` de ForgeEndertech, pasa por un puente estático (`mixins::random_overrides`). El puente llama a la sobrescritura del receptor, de la clase más derivada a la más general, y si no hay ninguna, a la de `Random`. Sin él, LOD sacaba sus números del generador congruente lineal sembrado en el constructor en lugar del `RandomSource` de la decoración.
- **`Collectors`.** `toList`, `toSet`, `toMap` y sus variantes no modificables, y `joining`, son `pumpkin/library/Gathered`. `Stream.collect(collector)` pasa a `ListStream.collect(Gathered)`.
- **Host.**
  - Un nivel responde por todas las interfaces de `ServerLevel`: alturas con los predicados de la generación, fluidos, `scheduleTick` de bloques y fluidos, `setBlockAndUpdate`, `removeBlock`, `dimensionType`, `getBlockEntity` (`null` para un bloque que no es `EntityBlock`), la semilla y el nivel del mar.
  - La región de generación tiene el aleatorio de vanilla (`worldgen_region_random`), `canSurvive`, `scheduleTick`, la semilla y la dimensión de su nivel.
  - `NormalNoise.createParity(...).create(random)` es el ruido de paridad de Pumpkin, el de su generación 26.3. `LegacyRandomSource`, `Vec3`, `BlockStateProperties` y `DoublePlantBlock.placeAt` siguen a vanilla.
  - `instanceof` de las clases vanilla de bloques sale de `block_classes.tsv`, generado desde el registro de 26.3.
  - Se sirven también `DoublePlantBlock.placeAt`, la aritmética de `BlockPos` y `Direction`, `Mth` y los `Direction.Plane`.

**Generación de depósitos.** Se generan 1024 chunks forzados alrededor del origen con la semilla 20261119. Fabric registra 7 depósitos naturales, y Pumpkin genera los mismos 7, con el mismo nombre, posición, chunk y tamaño, sin ningún rechazo. Pumpkin añade un octavo en el chunk [19, -19], fuera del anillo que Fabric decoró. LOD tiene en las dos plataformas los índices 34 y 35 en el paso de menas subterráneas. Una traza de las llamadas a `RandomSource` en el chunk [8, 11] coincide con la de Fabric durante 9346 extracciones. Luego se separan donde `OreChain` baraja direcciones según `CommonMath.RANDOM`, un `new Random()` sin semilla: ahí la forma de la cadena tampoco se repite entre dos arranques de Fabric. `/lods spawn_deposit_at_chunk` genera un depósito con su indicador. `deposits.dat` se escribe al parar con el formato de Fabric, y al reiniciar `/lods list_all_generated` lista los depósitos de antes.

Con los cuatro JAR reales, Pumpkin arranca sin ningún desvío de diagnóstico, y todos los manejadores corren sin fallos. `/lods list_active_deposits`, `/lods list_all_generated` y `/lods spawn_deposit_at_chunk` dan las mismas cuatro respuestas que en Fabric 26.3. Como en Fabric, los chunks del origen no generan depósitos. Una segunda prueba ejercita los ganchos de mundo:
  - carga un chunk con `forceload`;
  - pone y quita un bloque, lo que dispara las actualizaciones de vecinos;
  - invoca un objeto en el suelo, que hace correr el tick de la entidad;
  - lo mata;
  - y guarda los chunks al parar.

Sus siete respuestas son las de Fabric, en frío y en caliente. Lo único que cambia es cuántas veces la espera del arnés consulta si el chunk ya cargó.

**Ganchos de jugador con un cliente.** `benchmarks/fet_client.py` arranca Fabric y Pumpkin con los cuatro JAR y un cliente Fabric 26.3 con una sonda (`tests/fixtures/fet-client-probe`). El cliente:
- suelta el objeto de la mano;
- come una manzana de oro hasta el final;
- repara una espada en un yunque;
- cepilla arena sospechosa.

Mientras tanto, su inventario hace tick. En Pumpkin corren todos los manejadores sin fallos: `ServerPlayer.drop` 1 vez, `finishUsingItem` 1, `isValidRepairItem` 1, `BrushItem.onUseTick` 1 e `inventoryTick` unas 900. Comer, reparar y cepillar dan lo mismo que en Fabric:
- queda una manzana;
- la espada queda con daño 138 y coste 1;
- la arena sospechosa pasa a arena, y el pincel queda con daño 1.

El gancho del pincel de ForgeEndertech corre en las 16 pasadas. Al soltar, Pumpkin deja 4 panes en la mano y 1 objeto en el suelo, lo mismo que Fabric en una ejecución anterior. Soltar depende del momento: en otras ejecuciones, tanto Fabric como Pumpkin sin mods ignoraron el paquete.

Hasta tener la cesión del módulo (ver arriba), el tick de Pumpkin se paraba hasta 65 s durante una colocación, y ninguna de las cuatro acciones llegaba. Ahora el tick solo se retrasa una vez, 2 s al principio de la generación. Una colocación aún tiene el cerrojo hasta 6 s seguidos, pero ninguna llamada espera más de 0,75 s. Al probar salieron también:
- `ServerPlayer.level()` y `ItemStack` en `instanceof` sin servir;
- la profundidad compartida entre hilos.

En esa generación, el área permanente libera 93 172 llamadas. Las 107 colocaciones que generan un depósito o una geoda escapan al guardar su resultado en `WorldTargets`, y se quedan con toda la memoria de la generación: unos 405 MB en total, unos 3,8 MB por depósito. Con el área de 512 MB caben del orden de un centenar de depósitos generados antes de que las colocaciones empiecen a rechazarse por área llena. Hace falta un recolector que copie solo lo que sigue vivo.

## Rutinas de Math de HotSpot

En x86_64, HotSpot sustituye `Math.sin`, `cos`, `tan`, `exp`, `log`, `log10`, `pow`, `cbrt` y `tanh` por rutinas propias, derivadas de la libm de Intel, que no redondean igual que fdlibm. El intérprete usa las mismas rutinas que el JIT. `benchmarks/general_aot/hotspot/translate.py` traduce instrucción a instrucción los `stubGenerator_x86_64_*.cpp` de `jdk-25.0.5+8` (openjdk/jdk25u, GPLv2) a ensamblador de GNU en `src/aot/general_libm.S`, con sus tablas. El archivo generado conserva el aviso de licencia y se enlaza con cada módulo en x86_64. En otras arquitecturas esas funciones siguen fuera. Se supone SSE3: con o sin él, `movddup` y su alternativa dan los mismos bits. `Bits.java` y `bits.c` comparan las nueve funciones con `Math` en 100 031 valores: valores especiales, rangos, magnitudes de 10⁻³²⁰ a 10³⁰⁸ y patrones de bits aleatorios, con pares para `pow`. No hubo ninguna diferencia, ni con el JIT ni con `-Xint`. `Transcendental.java` las prueba a través del compilador. Con ellas y la barrera de escritura, en Minecraft se compilan 471 métodos y coinciden los 419 que la JVM ejecuta, en 19 650 casos. En Chunky se compilan 10, CommandWhitelist mantiene 21 y LuckPerms 12, todos idénticos a la JVM.

## Cadenas

`java.lang.String` es un objeto con un identificador de clase reservado y un campo que apunta a un `char[]` de unidades UTF-16. Cada literal distinto es un dato del módulo, objeto y array juntos, así que dos literales iguales son la misma referencia, como con el *interning* de Java. Se compilan `length`, `isEmpty`, `charAt` (con `StringIndexOutOfBoundsException`, estado 8), `hashCode` y `equals`, con la semántica de la JDK. La concatenación con `+` (`StringConcatFactory.makeConcatWithConstants`) admite cadenas, `null` incluido, enteros, `long`, `char` y `boolean`, con constantes de la receta. Calcula primero la longitud y escribe un único `char[]` en el área de la llamada. Un `switch` sobre cadenas funciona sin más, porque javac lo traduce a `hashCode`, `lookupswitch` y `equals`. Los decimales siguen a `Double.toString` y `Float.toString` de la JDK 19 y posteriores. Se escribe el decimal más corto que vuelve a dar el valor, el más cercano entre ellos y, si basta un dígito, el más cercano de uno o dos dígitos (`Double.MIN_VALUE` es `4.9E-324`). Entre 10⁻³ y 10⁷ va en notación normal y, fuera, como `d.dddE±n`, con `NaN`, `Infinity` y `-0.0`. Lo hace una rutina en C, `src/aot/general_runtime.c`, que `link_module` compila dentro de cada módulo. Prueba 1, 2, … dígitos con `printf("%.*e")`, que redondea correctamente, y con los dos vecinos de cada candidato, porque junto a una potencia de dos el intervalo de redondeo es asimétrico. Se queda con el primero que `strtod` (o `strtof`) devuelve igual.

`benchmarks/general_aot/dtoa` compara la rutina con la JVM en 196 319 valores: patrones de bits aleatorios, todas las potencias de dos con sus vecinos, los bordes de la notación y los casos especiales. No hay diferencias en `double` ni en `float`. La primera versión, sin los vecinos, fallaba en 55 potencias de dos.

Los decimales entran en la concatenación, en `StringBuilder.append(float)` y `append(double)` y en `String.valueOf`. También en `Integer.toString`, `Long.toString`, `Float.toString`, `Double.toString`, `Boolean.toString` y `Character.toString`, que se compilan como una concatenación de una pieza. Quedan fuera el resto de métodos de `String`.

Los sitios de concatenación y de lambdas se identifican por clase, índice de *bootstrap* y descriptor, porque javac comparte una entrada de *bootstrap* entre concatenaciones con la misma receta y distintos tipos. Al admitir decimales, `ContextIntProvider.longToIntSafe` dejó de compilar: su sitio con `long` comparte entrada con el de `float` de `floatToIntSafe`. Ahora compilan los dos. `Decimals.java` prueba concatenaciones, `append` y conversiones con los valores especiales. Los 99 métodos del fixture coinciden con la JVM en 4 708 casos, y Minecraft pasa a 344 iguales en 16 473 casos.

`StringBuilder` es un objeto con su `char[]` y su cuenta, y crece como en la JDK, hasta `max(necesario, 2 × capacidad + 2)`, copiando en el área de la llamada. Admite:

- los constructores `()`, `(int)`, con `NegativeArraySizeException`, y `(String)`, con `NullPointerException`;
- `append` de cadenas (`null` incluido), enteros, `long`, `char` y `boolean`;
- `toString`, `length` y `charAt`.

Como es mutable, cada `append` pasa por la barrera de escritura, así que un campo estático puede guardarlo.

`tests/fixtures/general-aot-objects/fixture/Strings.java` prueba literales con caracteres no ASCII, el *interning*, `hashCode`, `equals` entre copias, `charAt` con sus dos excepciones, un `switch` sobre una concatenación y concatenaciones con `Long.MIN_VALUE` e `Integer.MIN_VALUE`. Con el resto del fixture, los 35 métodos coinciden con la JVM en 1 651 casos. En Minecraft el resultado no cambia (311 iguales), porque sus cadenas están en código que también necesita el entorno del juego.

Otros 23 métodos de `String` van al runtime en C (`pumpkin_string_op`), con la semántica de la JDK: `startsWith` (también con desplazamiento), `endsWith`, `indexOf` y `lastIndexOf` de cadenas y de caracteres (los suplementarios se buscan como par de sustitutos), `contains` (si el argumento es una cadena), `compareTo`, `equalsIgnoreCase`, `isBlank`, `substring` (`StringIndexOutOfBoundsException`), `trim`, `strip`, `toLowerCase`, `toUpperCase`, `replace(char, char)`, `concat`, `repeat` (`IllegalArgumentException` si es negativo) y `toCharArray`. Las cadenas nuevas van al área de la llamada, y como en la JDK se devuelve la propia cadena cuando no cambia nada. `toLowerCase(Locale)` y `toUpperCase(Locale)` también, con `Locale.ROOT`, `ENGLISH`, `US` y `UK`, que son objetos fijos en los datos del módulo (`NullPointerException` con un `null`); no hay otras configuraciones regionales. `Locales.java` las prueba con un `Locale` guardado en un campo estático: los 224 métodos comparados del fixture coinciden con la JVM en 10 492 casos. Los cambios de mayúsculas fuera de ASCII dependen de las tablas de Unicode y de la configuración regional, así que dan el estado 11, igual que `equalsIgnoreCase` con caracteres distintos fuera de ASCII. `StringOps.java` prueba cada uno con cadenas vacías, espacios Unicode y un emoji: los 190 métodos comparados del fixture coinciden con la JVM en 8 855 casos. En Minecraft se compilan 455 métodos y coinciden los 404 que la JVM ejecuta, en 18 930 casos.

#### Campos estáticos e inicialización de clases

`getstatic` y `putstatic` se compilan para los campos estáticos primitivos, los arrays de primitivos y los objetos de clases simples con solo campos primitivos. Cada campo es un dato de 8 bytes del módulo. El campo se resuelve como en Java, subiendo por las superclases del JAR hasta la que lo declara, y `putstatic` estrecha igual que `putfield`. Una clase entra si no tiene `<clinit>` o si su `<clinit>` se compila, y su superclase es `Object` u otra clase que entra.

Cada clase con un `<clinit>` en su cadena tiene un inicializador con un indicador: 0 sin empezar, 1 empezado y 2 fallido. El inicializador inicializa primero la superclase y ejecuta `<clinit>` una sola vez por proceso. Se llama al entrar en un método exportado de la clase y antes de cada `getstatic`, `putstatic` o `invokestatic` de otra clase. Con el indicador a 1, un uso recursivo sigue adelante, como en Java. Si `<clinit>` lanza, el indicador pasa a 2 y ese uso y los siguientes devuelven el estado 6, que el ejecutor trata como caso fuera del frontend. La JVM daría `ExceptionInInitializerError` y luego `NoClassDefFoundError`. `new` también inicializa la clase (y su cadena) antes de crear el objeto, así que una clase simple puede tener `<clinit>`: `new` de ella solo se compila si su `<clinit>` y los de sus superclases compilan, salvo dentro de la propia clase, donde ya está inicializada (por ejemplo un `INSTANCE = new C()`). `Initialized.java` prueba una constante de `<clinit>` usada por el constructor, el orden superclase-subclase con `new` de la subclase y un singleton creado en su propio `<clinit>`. Una llamada virtual o de interfaz compila aunque alguna de sus sobrescrituras no lo haga: el receptor de esa clase da `UNSUPPORTED` al llegar.

Los objetos que crea `<clinit>` van a un área permanente de 16 MiB, reservada con `calloc` en la primera inicialización y nunca liberada, igual que la vida de una clase cargada. Fuera de `<clinit>` no se puede guardar una referencia en un campo estático, así que el área permanente nunca apunta al área de una llamada.

Una barrera de escritura comprueba en tiempo de ejecución cada `putfield` de referencia y cada `aastore` de referencias. Si el objeto destino está fuera de los `ARENA_BYTES` anteriores al `end` del área de la llamada, es un objeto permanente, alcanzado desde un campo estático, y la escritura da el estado 11, porque dejaría al área permanente apuntando a objetos que desaparecen al volver la llamada. Dentro de `<clinit>`, que se ejecuta en el área permanente, la barrera deja pasar todo. Por eso un campo estático puede guardar ahora objetos de cualquier clase que no sea una colección modelada ni `StringBuilder`. `Barriers.java` lee un objeto creado por el inicializador y comprueba que guardar en un array estático un objeto de la llamada da el estado 11. Los 230 métodos comparados del fixture coinciden con la JVM en 10 785 casos. Aceptar además campos de referencia de cualquier tipo en las clases simples dejó la compilación de Minecraft sin terminar en tres horas, así que sigue fuera.

El fixture añade una superclase con una tabla de cuadrados, una subclase con un objeto constante, un contador mutable y una clase cuyo `<clinit>` divide por cero. Sus 18 métodos coinciden con la JVM en los 792 casos ejecutados por ambos. Con una jerarquía abstracta de figuras (sobrescrituras, `super`, un método privado, `instanceof` y un `checkcast` que falla), los 21 métodos coinciden en 983 casos, incluidas 7 `ClassCastException`. Con una interfaz propia y lambdas (con capturas, con `this`, una referencia a método y un `Consumer` del JDK que llama a otra lambda), los 28 métodos coinciden en 1 315 casos. `Builders.java` añade métodos `default` sobrescritos y heredados y `StringBuilder` con sus excepciones; los 59 métodos del fixture coinciden en 2 810 casos. El método con el inicializador roto queda fuera en ambos lados. En Minecraft entran cuatro métodos más (311 iguales en 14 889 casos). La mayoría de sus campos estáticos (767 rechazos) guardan referencias a clases que no son simples (`Logger`, códecs, registros).

Los métodos que la JVM no ejecutó no inicializaron su clase fuera del juego o pasaron de 2 s con algún caso. En Minecraft quedan fuera sobre todo las llamadas a clases con inicializador o de fuera del JAR (104), `getstatic` (44) y las llamadas a métodos no compilados (28). La prueba `compiles_and_runs_minecraft_math_like_java`, con `PUMPKIN_AOT_MC_JAR`, enlaza el módulo y comprueba `Mth` (incluida la excepción de `floorDiv` por cero).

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


### Cargador de la instancia

Cada instancia declara su cargador en su `pumpkin.toml`. Pumpkin ignora la tabla, y la lee el instalador de compatibilidad:

```toml
[mods]
loader = "neoforge" # "fabric", "forge" o "neoforge"; sin la clave, "fabric"
```

Antes de leer ningún mod, el instalador mira los metadatos de cada JAR de `mods/`:
- `fabric.mod.json` es de Fabric;
- `META-INF/neoforge.mods.toml` es de NeoForge;
- `META-INF/mods.toml` es de Forge.

Un JAR que trae metadatos de algún cargador debe traer los del declarado. Si no, se rechaza con un mensaje que nombra el JAR, el cargador detectado y el declarado, por ejemplo: `mods/neo.jar: es un JAR de NeoForge, pero la instancia declara Fabric en pumpkin.toml ([mods] loader)`. Los JAR multicargador pasan si incluyen el declarado; en el corpus local hay 16, como Collective, First Join Message o Formations. Un JAR sin metadatos de cargador, como una biblioteca, no se juzga aquí.

`prepare-content-aot --neoforge` y `--forge` declaran su cargador en una instancia que no declara ninguno. En una que declara otro, o que tiene JAR de otro cargador, se detienen antes de escribir nada. Un valor desconocido, o una tabla `[mods]` sin `loader` cuando hay que declararlo, da un error que dice qué escribir.

### Metadatos de Forge y NeoForge

En una instancia que declara Forge o NeoForge, `content_profile/loader_mods.rs` lee de cada JAR de `mods/` su `META-INF/mods.toml` o `META-INF/neoforge.mods.toml`. Comprueba las dependencias y da el orden de carga. Lo hace al preparar y al arrancar la instancia, y también con `check-loader-dependencies <instancia>`, que lista los mods en ese orden.

- **Plataforma.**

  | Cargador | Minecraft | Cargador | `javafml` y `lowcodefml` |
  | --- | --- | --- | --- |
  | NeoForge | 26.3 | `neoforge` 26.3.0.113 | FancyModLoader 12.0.12 |
  | Forge | 26.3 | `forge` 66.1.9 | 66.1.9 |

  `loaderVersion` se comprueba contra el lenguaje que pide `modLoader`. Otro lenguaje, como Kotlin for Forge, queda fuera del perfil.
- **Mods.** Un JAR puede declarar varios `[[mods]]`. `version = "${file.jarVersion}"` se lee del `Implementation-Version` del manifiesto. Un id repetido entre JAR se rechaza.
- **Dependencias.** El `type` de NeoForge puede ser:
  - `required`: falta o fuera de rango, error;
  - `optional`: fuera de rango, error;
  - `incompatible`: dentro de rango, error;
  - `discouraged`: dentro de rango, aviso.

  Forge usa `mandatory = true/false`. Una dependencia de `side = "CLIENT"` no obliga al servidor.
- **Rangos.** Son los de Maven, como los lee FML: `[a,b)`, `(,b]`, `[a]`, uniones como `(,1.0],[1.2,)`, y una versión suelta, `*` o nada, que admiten cualquier versión. Las versiones se comparan como el `ComparableVersion` de Maven: números como enteros, de modo que 8.4 va antes que 8.40, y calificadores ordenados `alpha < beta < milestone < rc < snapshot < (versión) < sp`. Falta el anidado tras un `-` que hace Maven; ningún rango del corpus depende de él.
- **Orden de carga.** `ordering = "AFTER"` pone el mod después de su dependencia y `"BEFORE"` antes, entre los mods presentes. Si no hay restricción, el orden es el del id. Un ciclo se rechaza nombrando sus mods.

Con los JAR reales, Collective 8.87 y First Join Message 3.9 resuelven para NeoForge y para Forge, con Collective primero. Quitando Collective, el error dice `mods/firstjoinmessage-26.3.0-3.9.jar (firstjoinmessage): falta collective [8.40,)`. Los metadatos de Random Items Command y de Clumps NeoForge cumplen sus plataformas. Los JAR anidados de JarJar aún no se leen.

### Bus de eventos de NeoForge

En una instancia que declara NeoForge, el lanzador pasa al host los mods NeoForge, en su orden de carga, con `--neoforge-code`. Se compilan en un solo módulo con la opción `neoforge`, que entra en la clave de la caché.

- **Constructor.** Los puntos de entrada son las clases `@Mod`, salvo las de `dist = CLIENT`. Cada una recibe un ejecutor `pumpkin$initialize(IEventBus, ModContainer, Dist)` que llama al constructor con los argumentos que declara y en su orden, como hace FML. Una clase sin ese constructor se rechaza.
- **Oyentes.** Los métodos `@SubscribeEvent` y los cuerpos de lambda del mod se exportan: los de instancia reciben su objeto delante. Así el host puede llamar a lo que `IEventBus.register` nombra por reflexión.
- **Bus.** El host da a cada mod su propio bus y `NeoForge.EVENT_BUS` para el juego (`server_mixins/neoforge.rs`). Un oyente llega de tres formas:
  - `addListener(Consumer)`, `addListener(EventPriority, Consumer)` o `addListener(EventPriority, boolean, Consumer)`: el evento es el último parámetro del método al que apunta la lambda; las formas con `Class` lo toman de la clase;
  - `register(Clase.class)`: los métodos `@SubscribeEvent` estáticos de esa clase;
  - `register(objeto)`: sus métodos de instancia.

  Un registro sin oyentes se rechaza, como en NeoForge. Un evento corre sus oyentes de `HIGHEST` a `LOWEST` y, dentro de una prioridad, en orden de registro. Cuando un oyente cancela un evento cancelable, los siguientes no lo reciben salvo los que piden `receiveCanceled`.
- **Eventos publicados.**
  - Tras los constructores, `FMLCommonSetupEvent` y `FMLLoadCompleteEvent` en cada bus de mod.
  - Al arrancar, `ServerAboutToStartEvent`, `ServerStartingEvent` y `ServerStartedEvent`.
  - Al parar, `ServerStoppingEvent` y `ServerStoppedEvent`.
  - Al registrar comandos, `RegisterCommandsEvent`, cuyo `getDispatcher()` es el dispatcher de los comandos de Fabric.
  - Al arrancar, entre `ServerAboutToStartEvent` y `ServerStartingEvent`, `LevelEvent.Load` de cada nivel; al parar, tras `ServerStoppingEvent`, `LevelEvent.Unload`.
  - En cada tick, una vez arrancado el servidor, `ServerTickEvent.Pre` y `LevelTickEvent.Pre` de cada nivel al empezar (el `ServerTickStartEvent` de Pumpkin), y `LevelTickEvent.Post` de cada nivel y `ServerTickEvent.Post` al acabar (`ServerTickEndEvent`). Pumpkin hace el tick de los niveles entre esos dos eventos, así que todos los `Pre` de nivel llegan antes del primer tick de nivel.
  - Al entrar un jugador (`PlayerJoinEvent`), `EntityJoinLevelEvent` y `PlayerLoggedInEvent`; al reaparecer (`PlayerRespawnEvent`), `EntityJoinLevelEvent` y `PlayerRespawnEvent`; al salir (`PlayerLeaveEvent`), `PlayerLoggedOutEvent`. `EntityJoinLevelEvent` solo se publica para jugadores.
  - Cuando un jugador rompe un bloque (`BlockBreakEvent` de Pumpkin), `BreakBlockEvent`; si un oyente lo cancela, el bloque se queda.
  - Cuando un bloque actualiza a sus vecinos (el gancho `NEIGHBORS_UPDATE_HOOK` del motor), `BlockEvent.NeighborNotifyEvent`, cuyo `getNotifiedSides()` es una lista del módulo con los lados en el orden del enum. Su cancelación todavía no evita las actualizaciones.

  Los getters de cada evento (`getLevel`, `getPos`, `getState`, `getPlayer`, `getEntity`, `getServer`, `isCanceled` y `setCanceled`) devuelven objetos del servidor. `instanceof` reconoce sus superclases (`BlockEvent`, `PlayerEvent`, `EntityEvent`, `ICancellableEvent`). NeoForge no deja escuchar eventos abstractos, y ninguno de los publicados tiene subclases, así que un oyente recibe la clase exacta de su evento.

  El compilador trata las llamadas a `java.util.EnumSet` como llamadas a `Collection` (`stream()` incluida) y deja que `EnumSet` cruce como lista del módulo.

El mod de prueba `tests/fixtures/neoforge-bus-probe` se compila con `javac` contra stubs de la API de NeoForge, que no entran en su JAR. Usa todas esas formas: el constructor con bus y contenedor, una referencia a método, lambdas en dos prioridades, una clase con métodos estáticos de prioridad `HIGHEST`, `NORMAL` y `LOWEST`, y una instancia. Con un comando `/busprobe`, Pumpkin responde lo mismo en frío y en caliente:

`ctor:busprobe,setup,complete:high,complete:normal,starting:highest:true,starting:inst,starting:lowest,started`

El mismo JAR en un servidor NeoForge 26.3.0.113 real (FancyModLoader 12.0.12), con `/busprobe` desde la consola, responde exactamente esa cadena.

Los eventos de juego se prueban con `tests/fixtures/neoforge-event-probe`, compilado contra el JAR real de NeoForge de un servidor instalado. `benchmarks/neoforge_events.py` arranca un servidor NeoForge 26.3.0.113 y Pumpkin con ese mod y un cliente Fabric 26.3 con la sonda de `fet-client-probe`. El jugador, en creativo, rompe un bloque de oro, que la sonda cancela, y uno de piedra. Después, la consola coloca un bloque de redstone y mata al jugador, que reaparece. Las seis comprobaciones coinciden (6/6):

- `/eventprobe`: `load,load,load,starting,stick:pre,ltick:pre,ltick:post:true,stick:post:true,join:PumpkinBench:false,login:PumpkinBench,break:2,150,2:PumpkinBench,break:seen:true,break:4,150,4:PumpkinBench,break:normal,break:seen:false,notify:6,150,0:6,join:PumpkinBench:false,respawn:false`;
- el bloque de oro sigue y el de piedra no;
- la reaparición;
- al parar, el `PlayerLoggedOutEvent` y las tres descargas de nivel.

Al montarlo apareció que Pumpkin guarda la regla `immediate_respawn` pero no la aplica, así que el cliente pide la reaparición como el botón de la pantalla de muerte.

Al probarlo apareció un fallo de Pumpkin: al completar un `pumpkin.toml` incompleto, lo reescribía desde su estructura y borraba las tablas que no conoce, `[mods]` incluida, así que el segundo arranque perdía el cargador. Ahora `pumpkin-config` añade al final las tablas desconocidas de primer nivel.

### FallingTree en una instancia NeoForge

FallingTree 25 (LGPL), un JAR para Fabric, Forge y NeoForge, arranca en Pumpkin como mod NeoForge. Lo que hizo falta:

- **Mixins por cargador.** En una instancia NeoForge, los mixins son los de las entradas `[[mixins]]` de `neoforge.mods.toml`, no los de `fabric.mod.json`. La parte NeoForge de FallingTree no declara ninguno.
- **Gson de la biblioteca.** El modelo enlaza objetos anidados, listas, mapas, enums (por nombre de constante), `@SerializedName` y `@Expose` con `excludeFieldsWithoutExposeAnnotation`. También admite `disableHtmlEscaping` y números decimales. Se enlazan las clases que un literal de clase nombra junto a `fromJson` y las que un literal nombra cuando tienen campos con anotaciones de Gson, más las clases de sus campos. Un `fromJson(reader, clase)` con la clase en una variable pasa por `gson$dispatch`, que la compara con cada clase enlazada. Un campo de otro tipo sin `@Expose` se omite con esa opción; sin ella, el modelo lanza `UnsupportedOperationException`. El `config/fallingtree.json` que escribe Pumpkin es idéntico byte a byte al de NeoForge.
- **Biblioteca.** `Comparator.comparingInt` y `reversed`. `EnumSet.allOf(E.class)` de un enum del JAR se convierte en la lista de `E.values()`. Una clase que hereda de `LinkedList` pasa a heredar de `LinkedListBase`, como ya ocurría con `LinkedHashSet`. Se añaden `Objects.isNull` y `nonNull`.
- **Host.**
  - `Files.isRegularFile` e `isDirectory`, y las opciones de apertura `CREATE`, `TRUNCATE_EXISTING` y `WRITE`.
  - `Registries.ENCHANTMENT`.
  - `Direction.name`, `ordinal` y `valueOf`.
  - `Level.getChunk(BlockPos)`: antes, con un solo argumento, el slot hacía pánico y tumbaba el servidor.
  - `BlockState.tick` y `randomTick`.
  - `instanceof RandomSource`.
  - `Player.isCreative`, `isSpectator` e `isCrouching`.
- **Minería.** El parche `vanilla-stop-destroy-after-abort` corrige una diferencia con vanilla. Un cliente que manda ABORT y luego STOP sobre el mismo bloque, porque su objeto en la mano cambió mientras minaba, rompía el bloque en vanilla. En Pumpkin no lo rompía, porque el STOP exigía que el jugador siguiera minando.

Para talar el árbol hizo falta además:

- **Eventos propios.** FallingTree publica su propio `FallingTreeBlockBreakEvent`, una subclase de `BreakBlockEvent`, con `NeoForge.EVENT_BUS.post`, para que otros mods puedan proteger cada tronco. El host construye esa subclase como un `BreakBlockEvent` que recuerda su clase propia. `IEventBus.post`, dentro de la llamada del mod, da el mismo objeto a los oyentes de su clase y a los de `BreakBlockEvent`, por prioridad. `instanceof` y `checkcast` a la subclase la reconocen.
- **Biblioteca.**
  - `PriorityQueue`: el montículo de la JDK. Coincide con `java.util.PriorityQueue` en orden de extracción y de iteración en 2000 rondas aleatorias.
  - `AtomicInteger`, también para los mods, con `updateAndGet` y `accumulateAndGet`.
  - Streams: `Stream.limit`, `max` y `mapToLong(...).sum()`; un `checkcast` a `Stream` es a `ListStream`.
  - `Collection.removeAll`.
  - `Entity.entityTags()`, un conjunto vacío del módulo: Pumpkin no guarda etiquetas de entidad.
  - Los campos de tipo `EnumSet`, como `Collection`.
- **Host.**
  - `ItemTags.*` e `ItemStack.is(TagKey)`.
  - El desgaste de herramientas: `isDamageableItem`, `getMaxDamage`, `getDamageValue`, `hurtAndBreak` e `isCorrectToolForDrops`.
  - `Item.getDestroySpeed`.
  - `Player.getMainHandItem`, `causeFoodExhaustion` y `awardStat` (sin efecto).
  - `EquipmentSlot.*`.
  - `Registry.get(id)` de bloques.
  - `BlockPos.betweenClosedStream`.

`benchmarks/fallingtree.py` construye un roble de seis troncos bajo hojas persistentes y da a un jugador en supervivencia un hacha de diamante, que mina el tronco de abajo. Pumpkin coincide con NeoForge real en las seis comprobaciones (6/6): los seis troncos rotos, las hojas, los seis troncos recogidos, el hacha con 6 de daño, la minería y la configuración.

Quedan dos diferencias que el resultado no muestra:

- **Compatibilidad con Tetra.** `TetraCompat` usa reflexión, `getClass` y `getMethod`, dentro de un `try/catch`. En Pumpkin la reflexión sobre clases del servidor es un rechazo, no una excepción de Java, y corta el oyente después del desgaste del hacha.
- **Tick de hojas.** El tick que FallingTree aplica a las hojas cambia su distancia en Pumpkin, y en NeoForge no. La notificación a vecinos que eso provoca añade a la colección que FallingTree está recorriendo, lo que lanza `ConcurrentModificationException`, igual que haría Java.

Las notificaciones a vecinos pesan. En el mismo escenario, NeoForge real lanza unas 79 000 (69 000 de hojas que recalculan su distancia al cargar el chunk) y Pumpkin unas 128 000. Cada una llama al oyente de FallingTree, que pide al host unas 22 cosas: los getters del evento, `getNotifiedSides`, `Direction.name` e `instanceof` por cada lado, `instanceof ServerLevel`, `isClientSide`, `getBlock` y `Blocks.AIR`. Cada slot recorría las diez etapas del host antes de llegar al `match` final, unos 8 µs por slot con el host en debug. Ahora esos slots se sirven al principio, solo para el receptor exacto, y los getters de un evento NeoForge van directos a `neoforge::serve`: ninguna etapa anterior los responde, así que el resultado no cambia. La variable `PUMPKIN_AOT_TRACE_CALLS` se lee una sola vez. El retraso del servidor en `fallingtree.py`, con el host en debug, baja de unos 28 s a unos 14,5 s (6/6). `eventprobe` sigue 6/6 y Alternate Current 140/140 en frío y en caliente. El host en release no se puede compilar en esta máquina: un solo `rustc` pasa de 9 GiB.

### Mods de Serilum en una instancia NeoForge

Los mods de Serilum (Villager Names, Starter Kit, Double Doors) y Collective llevan en un mismo JAR su código común tres veces, una por cargador: `*_common_fabric`, `*_common_forge` y `*_common_neoforge`. NeoForge solo carga la copia que alcanzan sus clases `@Mod`.

- **Clases cargadas.** En una instancia NeoForge, el compilador solo compila las clases que la JVM cargaría. Parte de las clases `@Mod`, las de los mixins y las de `META-INF/services`, y sigue los nombres de clase que cada clase menciona. Las copias para Fabric y Forge se quedan fuera, junto con sus llamadas a esas bibliotecas. FallingTree y `eventprobe` siguen dando 6/6.
- **Collective para cualquier cargador.** El host sirve `DuskConfig` y el resto de la API de Collective por su nombre dentro del paquete común, sea el de Fabric, el de Forge o el de NeoForge. El código de Collective propio de un cargador (`collective/<cargador>/`) nunca se sirve. Se usa la Collective 8.87 fijada, que los tres mods aceptan.
- **Diagnóstico.** Cuando un mod llama a miembros de Collective que el host no sirve, el error los lista todos juntos.

**Villager Names 9.0.** Funciona igual que en NeoForge real. `benchmarks/villager_names.py` comprueba ocho cosas y las ocho coinciden:

- un aldeano y un comerciante errante reciben un nombre de las listas de Collective, y un cerdo no;
- `/villagernames`, `unname` y `name` se comportan igual y dan los mismos mensajes;
- los ficheros escritos son idénticos byte a byte, incluido `config/serilum/collective/entity_names.json`.

Lo que hizo falta:

- **`EntityJoinLevelEvent` para cualquier entidad.** El parche `neoforge-entity-join-hook` añade `ENTITY_JOIN_HOOK` a `World::add_entity_silent`. El host publica el evento con la entidad, y si se cancela la entidad no entra.
- **Collective.**
  - **Lo nuevo:** `GenerateJSONFiles.requestJSONFile` copia el fichero desde `data/collective/json` del JAR con el formato del Gson de Collective: dos espacios de sangría y sin escapar HTML. `GlobalVariables.femaleNames` y `maleNames` son listas del módulo que se leen una vez.
  - **Funciones servidas:** `isInIdList`, `getConfigDirectory`, `isModdedVillager`, `nameEntity`, `capitalizeEveryWord`, `sequenceCount`, `sendTranslatableMessage`, y `sendMessage` a la fuente de un comando.
  - **`GlobalVariables.random`** pasa a ser el `Random` del módulo (`CollectiveGlobals`).
  - **Configuración:** `DuskConfig.Entry` acepta `filter`, que solo usa la pantalla del cliente.
- **Host.**
  - Entidades que no son jugadores: `instanceof` según su tipo, `getType`, `EntityType.getKey`, `hasCustomName`, `getName`, `setCustomName`, `addTag`/`removeTag` (las etiquetas de Pumpkin) y `ServerLevel.getAllEntities`.
  - `ModLoadingContext.registerExtensionPoint`: el servidor lo guarda sin llamarlo.
  - Los colores de `ChatFormatting`.
  - `StandardCharsets` como objetos del host.
  - `File.separator`, `File.isDirectory`, `Files.readString` y `PrintWriter(nombre, charset)`.

`PlayerInteractEvent.EntityInteract` no se publica: el mod solo guarda en él el aldeano para el título de la pantalla de comercio, que dibuja el cliente. Hay una diferencia que el resultado no muestra: el mensaje de `/summon` de Pumpkin se escribe antes de que la entidad entre, así que nombra el tipo y no el nombre nuevo.

**Starter Kit 9.0.** Funciona igual que en NeoForge real. `benchmarks/starter_kit.py`, con un cliente Fabric 26.3, comprueba cinco cosas y las cinco coinciden:

- el kit de la primera entrada: espada de madera, nueve panes, botas de cuero y escudo;
- `/starterkit`;
- la reaparición, que no vuelve a dar el kit;
- los once ficheros de `config/serilum/starterkit`, idénticos byte a byte.

Lo que hizo falta:

- **Clases de cliente.** En NeoForge, el filtro de clases cargadas deja fuera las que nombran `net/minecraft/client` o `com/mojang/blaze3d`: pantallas, eventos y funciones de cliente que un servidor dedicado nunca carga.
- **Collective.**
  - **Kit:** `GearFunctions.setPlayerGearFromGearString` porta sus cadenas de equipo: el corte, las ranuras, `TagParser.parseCompoundFully` con el lector SNBT de Pumpkin e `ItemStack.CODEC` con `ItemStack::read_item_stack`. También `ItemFunctions.giveOrDropItemStack` y `NumberFunctions.isNumeric`.
  - **Tareas:** `TaskFunctions.enqueueCollectiveServerTask` guarda el lambda y lo ejecuta en el tick del servidor que toca. Conserva los objetos del servidor que capturó, y los del módulo se quedan en la ejecución que los creó (`retain`).
  - **Mundo:** `WorldFunctions.getWorldPath` y `getWorldFolderName`.
  - **Red:** el registro de paquetes devuelve un registrador inerte, y `Dispatcher.sendToClient` no envía nada, porque un cliente sin el mod no tiene ese canal.
  - **Diagnóstico:** los miembros de Collective que el host no sirve ya no impiden cargar el mod. Se nombran al cargar y fallan solo si se llaman, como cualquier slot del host. Aquí son los comandos que crean kits a partir del inventario y las ranuras de Curios y Trinkets.
- **Biblioteca.**
  - `File.listFiles()` y `listFiles(FileFilter)` pasan a `DirectoryListing.files`: el host lista los ficheros y el filtro se ejecuta en el módulo.
  - `System.lineSeparator()`.
  - Expresiones regulares: el modelo admite `\R`, y un `String.split` con un patrón constante que no es literal va al modelo con la semántica de `Pattern.split`. Coincide con la JDK en 200 000 rondas aleatorias.
  - `Comparator.naturalOrder`, `reverseOrder` y `thenComparing`.
  - `java.lang.reflect.Type` y `Gson.fromJson(String, Type)` para el `TypeToken` del mapa de seguimiento.
  - `Entity.getUUID()` como el `UUID` del módulo, a partir de las dos mitades que da el host (`HostEntities`).
- **Host.**
  - El inventario del jugador: `getInventory`, `getItem`, `setItem` y `clearContent`.
  - `getItemBySlot` con `EquipmentSlot` reales.
  - `inventoryMenu.sendAllDataToRemote`.
  - `isRemoved`, `getStringUUID`, `isDedicatedServer`, `MinecraftServer.getWorldPath(LevelResource)` y `EntityArgument.player()`/`getPlayer`.
  - `NonNullList.withSize`, `Files.readAllLines`, `PrintWriter.print`/`println` y `FMLEnvironment.getDist()` con `Dist`.
  - `Component.translatable` con los textos de Collective.
- **Motor.** El parche `vanilla-player-equipment-nbt` guarda la armadura y la mano secundaria solo en `equipment`, como vanilla 26.3, y no escribe `equipment` si está vacío. Antes las repetía en `Inventory` con las ranuras antiguas. La lectura sigue aceptando los dos formatos.

Falta el mixin de Double Doors en `InteractWithDoor`, que captura variables locales.

### Bus de eventos de Forge

Forge 26.3 (66.1.9) usa EventBus 7, que el host sirve sobre el mismo bus que NeoForge. Una instancia que declara `loader = "forge"` compila sus mods Forge como los de NeoForge:

- **Mods.** Las clases `@Mod` de Forge (`net/minecraftforge/fml/common/Mod`) y sus `@SubscribeEvent` (`net/minecraftforge/eventbus/api/listener/SubscribeEvent`) se reconocen igual. La prioridad de Forge, un byte de 127 a −128, se traduce a las cinco de NeoForge. Solo se toman los `@Mod` del cargador de la instancia, y con ellos sus clases.
- **Constructor.** El de un `@Mod` recibe `FMLJavaModLoadingContext`, que es el grupo de buses del mod.
- **Mixins.** Se leen de `MixinConfigs` del manifiesto del JAR, como hace Forge.
- **Caché.** La identidad del módulo distingue NeoForge de Forge.
- **Bus.**
  - `getModBusGroup()` y `BusGroup.DEFAULT` son el bus del mod y el del juego.
  - `Evento.getBus(grupo)` y `Evento.BUS` dan el bus de ese evento, y `addListener` (con prioridad o sin ella) le añade el oyente.
  - `BusGroup.register(lookup, clase)` registra los `@SubscribeEvent` de la clase. `MethodHandles.lookup()` es del host, que no lo usa.
- **Eventos.** Cada evento que publica el host llega también a los oyentes de su clase Forge: el mismo nombre bajo `net/minecraftforge/event` y `net/minecraftforge/fml`, salvo `TickEvent$ServerTickEvent` y `TickEvent$LevelTickEvent` y `BlockEvent$BreakEvent`.
- **Lado.** `FMLEnvironment.dist` es el servidor dedicado.
- **Clases de cliente.** El filtro de clases cargadas deja fuera solo las que extienden o implementan una clase del cliente. Una clase que solo llama al cliente se carga, como en la JVM. Es el caso del `IntegrateForgeConfig` de Serilum, que el constructor llama en el servidor.

Con Forge 26.3-66.1.9 real como referencia, Villager Names (8/8) y Starter Kit (5/5, con cliente) dan lo mismo en una instancia Forge de Pumpkin. `villager_names.py` y `starter_kit.py` tienen el modo `forge`, y `PUMPKIN_LOADER=forge` para la instancia de Pumpkin; `REF=forge SIDE=pumpkin-forge` compara las dos ejecuciones.

### Registros diferidos de NeoForge

El host ejecuta los `DeferredRegister` de bloques e ítems de un mod NeoForge (`DeferredRegister.Blocks`, `DeferredRegister.Items`, `create` y `createDataComponents`). `register(IEventBus)` activa el registro. Al construir el mod, antes de `FMLCommonSetupEvent`, el host llama a las fábricas de cada entrada en orden: primero los bloques y después los ítems. Las registra en el registro dinámico de Pumpkin con la paleta y la sincronización de IDs del [contenido Fabric](#contenido-registrado-por-inicializadores-fabric), y rellena los `DeferredHolder` (`get`, `value`, `getId`).

- **Bloques.** `registerBlock`, `registerSimpleBlock` y `register(name, supplier)`. Las propiedades se toman de `BlockBehaviour$Properties` (`of`, `ofFullCopy` y sus setters), con `MapColor` y `SoundType`. `lightLevel` se evalúa con el estado por defecto.
- **Ítems.** `registerSimpleBlockItem`. El nombre de un `BlockItem` con `useBlockDescriptionPrefix` es la clave `block.<ns>.<id>` de su bloque, como en vanilla. Los nombres `en_us` salen de `assets/<ns>/lang/en_us.json` del JAR.
- **Datos.** Las etiquetas, tablas de botín y recetas del JAR se cargan como las de un mod Fabric con datos. Las condiciones de carga `neoforge:conditions` y `forge:conditions` (`mod_loaded`, `not`, `and`, `or`, `true` y `false`) excluyen los ficheros cuyos mods faltan en la carpeta de mods. Una condición sin modelo detiene la carga.

- **Bloques de clase propia.** Una clase del mod que extiende un bloque del servidor y cuyo constructor hace algo más que llamar al de su superclase, como `ElevatorBlock`, ya se compila (`mixins::hosted_constructors`, solo en grupos FML). `new C` pasa a ser `C.pumpkin$new()`, y el servidor crea un objeto de clase `C`, cuyo tipo indica su superclase del servidor más cercana. Los constructores se ejecutan compilados sobre ese objeto. El `super(...)` a la clase del servidor pasa a ser `this.pumpkin$super(...)`, que el host atiende como el constructor de vanilla: guarda las propiedades y llama al `createBlockStateDefinition` compilado de la clase. Los campos de instancia de esas clases son del servidor (`get.` y `set.`), y una clase así es alojada aunque los tenga.
- **Estados.** `BooleanProperty.create`, `HorizontalDirectionalBlock.FACING`, `StateDefinition.Builder.add`, `defaultBlockState`, `setValue` y `registerDefaultState`. El bloque se registra con sus propiedades y su estado por defecto. El parche del motor `dynamic-block-custom-properties` deja que `setblock` y `execute if block` nombren las propiedades propias de un bloque dinámico, que `Property` no modela.
- **Entidades de bloque.** El `DeferredRegister` de `BLOCK_ENTITY_TYPE` se ejecuta tras registrar los bloques, porque su proveedor los nombra. `new BlockEntityType(fábrica, bloques...)` da un tipo que Pumpkin registra para cada bloque. El parche `dynamic-block-entity-shared-type` permite que varios bloques compartan un tipo, como en vanilla. La entidad es un objeto de la clase del mod, que crea su fábrica (`BlockEntityType.create`). `saveAdditional` y `loadAdditional` se ejecutan compilados con un `ValueOutput` y un `ValueInput` sobre NBT, y `data merge` vuelve a cargar la entidad como en Pumpkin. Los códecs son del host: `BlockState.CODEC` en el formato de 26.3 (una cadena sin propiedades, y si no `{id, properties}`), `Codec.PASSTHROUGH`, `comapFlatMap` con la lambda del mod sobre un `Dynamic` del NBT, `withAlternative`, `Dynamic.renameField` y `Codec.parse`.
- **Compilador.** Un `TreeMap` de un enum de Minecraft (de un `EnumMap`, incluidos sus campos) compara con `compareTo` del servidor. Un `DeferredHolder` que el mod guarda como `Supplier` responde `get` en el servidor. Un `Block[]` del servidor se puede convertir sin comprobar sus elementos. Una clase constructible cuya subclase alojada no lo es ejecuta su constructor compilado.

Crate Delight 26.09.15 para NeoForge 26.3 registra sus 29 cajas como bloques e ítems. Contra NeoForge 26.3.0.113 real, `crate_delight.py` compara 30 valores por consola: colocación, la etiqueta `minecraft:mineable/axe`, el botín al romper, `loot spawn` y `summon` del ítem con su nombre. Las recetas que dependen de Farmer's Delight quedan fuera en los dos servidores. Pumpkin da los 30 iguales.

Elevator Mod 1.16.6 para NeoForge 26.3 (16 ascensores, con su entidad de bloque y su configuración `elevatorid-synced.toml`, idéntica a la de NeoForge) da lo mismo que NeoForge 26.3.0.113 real en `elevator.py`, 40/40 con cuatro colores:
- la colocación con estados y `execute if block` con sus propiedades;
- la etiqueta `elevatorid:elevators`;
- los datos de la entidad;
- el camuflaje por `data merge`, tanto con el formato antiguo `{Name, Properties}`, que decodifica el códec alternativo del mod, como guardado en el formato nuevo;
- el botín al romper, `loot spawn` y `summon` con su nombre.

Forge usa el mismo modelo con su `DeferredRegister` (`net/minecraftforge/registries`): `ForgeRegistries.BLOCKS` e `ITEMS`, `register(name, supplier)` con su `RegistryObject` y `key(name)`. Un mod puede crear un bloque de una clase vanilla, como `new TrapDoorBlock(tipo, propiedades)`. Ese bloque toma los estados de un bloque vanilla de esa clase (`oak_trapdoor`). Su comportamiento, como abrir la trampilla, es todavía el de un bloque simple. Los bloques se registran antes de ejecutar los proveedores de ítems, porque un `BlockItem` lee el `RegistryObject` de su bloque. El nombre del ítem es su propia clave, como da `Item.Properties.setId`. Macaw's Trapdoors 1.1.5 para Forge 26.3 registra 224 trampillas y 237 ítems. En `trapdoors.py` (modo `forge`) da lo mismo que Forge 26.3-66.1.9 real, 28/28 con cuatro trampillas: colocación con estados, `execute if block`, las etiquetas `#minecraft:trapdoors` y `#minecraft:mineable/axe`, el botín, `loot spawn` y `summon` con su nombre.

La prueba usa un repetidor para el camuflaje con propiedades. Con unas escaleras, `waterlogged` y `half` caen en el mismo cubo del `HashMap` de Java. Vanilla las imprime en orden de inserción, pero la impresora de `data get` de Pumpkin las ordena alfabéticamente dentro del cubo, porque `NbtCompound` no guarda el orden. Es una limitación del núcleo que el mod no causa. El teletransporte del ascensor llega por un paquete del cliente y queda fuera de esta prueba.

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

El tipo de dimensión debe contener todo el rango vertical del ajuste de ruido. El rango puede empezar por encima del fondo de la dimensión. Se admiten las etiquetas `infiniburn` vanilla de Overworld, Nether y End, y las etiquetas de bloques propias de un JAR. El host rechaza ajustes no implementados, biomas fijos desconocidos y alturas incompatibles antes de abrir el mundo. La huella del guardado incluye la configuración del generador y la fuente de biomas. [Lector de datos Fabric](../../src/worldgen/fabric.rs) · [Host](../../tests/experiments/cooking-pot-world/src/dimensions.rs)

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

## Plugins Bukkit compilados enteros

Fila 11. Un plugin Bukkit, Spigot o Paper que el perfil de anuncios no admite se compila entero con el frontend general, como un mod NeoForge, y el host sirve la API de la plataforma sobre los objetos de Pumpkin. [Plan](PLAN-11.md)

**Descriptor y carga.** `plugin.yml` y `paper-plugin.yml` se leen como Bukkit: nombre, `main`, versión (también un número, `3.0`), `api-version`, `depend`, `softdepend`, `loadbefore`, comandos y permisos con sus valores por defecto e hijos. Las dependencias de Paper por fase (`dependencies.server`) cuentan como `depend` o `softdepend`. El lanzador pasa al host cada JAR de `plugins/` que el perfil no admite, con `--bukkit-code`, en el orden de sus dependencias. Una dependencia que falta se rechaza nombrando el JAR, y una `api-version` posterior a 26.3 se rechaza con el diagnóstico del perfil. El `bootstrapper` y el `loader` de Paper se rechazan.

**Compilador.** `Fml::Bukkit` compila los JAR como un grupo, con las clases que alcanza la clase `main`. Los paquetes de la plataforma (`org/bukkit`, `io/papermc/paper`, `com/destroystokyo/paper`, `net/kyori`, `net/md_5/bungee`, `org/spigotmc`) y el `Logger` de `java.util.logging` son del servidor. La clase `main` extiende `JavaPlugin`, así que es un objeto del servidor que guarda sus campos (`get.`/`set.`) y cuyos métodos heredados (`getConfig`, `getCommand`, `getDataFolder`, `getLogger`...) sirve el host. Se exportan los `@EventHandler` con su prioridad e `ignoreCancelled`, y el `onCommand`, `onTabComplete` y `run` de las clases del plugin. Un `String[]` de argumentos cruza al módulo, y un `onTabComplete` devuelve su lista. `JavaPlugin.getPlugin(C.class)` pasa a buscar el plugin por el nombre de su clase. Para la JDK se añaden:
- el reloj del servidor (`System.currentTimeMillis` y `nanoTime`);
- `StringBuffer` como `StringBuilder`;
- `Matcher.appendReplacement` y `appendTail`, y `Pattern.quote` (el texto del patrón es otro, sus coincidencias no);
- `Long.parseLong`;
- `UUID.randomUUID`, `fromString` y `toString`;
- `Class.forName`, que no encuentra ninguna clase (así lo esperan las comprobaciones de Folia);
- `new String(byte[])` y `getPackage().getName()`;
- `nop`;
- los ejecutores en segundo plano de bStats, que aceptan sus tareas y no las ejecutan: la telemetría no se envía.

`System.getProperty` de una clave que no es de la JVM da `null` también para los mods, porque Pumpkin no recibe `-D`.

**Runtime.** El host carga los plugins en un módulo propio. Cada módulo tiene ahora su `Runtime` (ids de clase, tabla del host), y un puntero por hilo lo elige mientras el módulo se ejecuta o el host le prepara argumentos, así que los plugins conviven con los mods de código en la misma instancia. Cada plugin es un plugin de Pumpkin:
- al activarse se ejecutan el constructor, `onLoad` y `onEnable`, y se registran sus comandos;
- `plugin unload` ejecuta `onDisable` y retira sus comandos y oyentes.

Lo que sirve el host:
- **Comandos.** Cada comando de `plugin.yml` y sus alias van al dispatcher de Pumpkin con sus argumentos como texto. Sin el permiso el jugador no ve el comando, como en Paper. El ejecutor y el completador son los que fijó el plugin, o el propio plugin. Si devuelve `false`, se envía el `usage` (vacío si `plugin.yml` no lo da, como en `PluginCommand`). Los argumentos se parten como `StringUtils.split`. También `performCommand` y `getPluginCommand`.
- **Permisos.** `hasPermission` sigue los valores por defecto (`op`, `true`, `false`, `not op`) y los hijos de los permisos declarados o añadidos con `addPermission`. Uno sin declarar es solo de operadores, y la consola los tiene todos.
- **Eventos.** `PlayerJoinEvent`, `PlayerQuitEvent`, `PlayerDeathEvent` y sus mensajes, `PlayerMoveEvent` y `AsyncPlayerChatEvent` con su cancelación, y `PlayerRespawnEvent` con su ubicación. Se ejecutan de `LOWEST` a `MONITOR` en orden de registro, sobre los eventos de plugin de Pumpkin.
- **Configuración.** `getConfig` es el `config.yml` de la carpeta del plugin, con el del JAR como valores por defecto, en un árbol ordenado como el `LinkedHashMap` de Bukkit. Se escribe como SnakeYAML con las opciones de Bukkit: comillas, `{}` vacío, listas al nivel de su clave y los comentarios del fichero leído. Se sirven:
  - `saveDefaultConfig`, `saveConfig`, `reloadConfig` y `saveResource`;
  - `YamlConfiguration.loadConfiguration`, `save` y `load`;
  - `options().copyDefaults` y `header`, y `addDefault`;
  - las secciones, con la que `getConfigurationSection` crea vacía si solo la tienen los valores por defecto;
  - los valores en caja (`Integer`, `Double`, `Float`, `Boolean`).
- **Planificador.** `runTask`, `runTaskLater`, `runTaskTimer` y sus formas asíncronas, y el planificador global de Folia, se ejecutan al final del tick.
- **Mundo y jugador.** `Location`, `teleport` y `teleportAsync` en el mismo nivel, `getSpawnLocation`, `getWorlds`, `getEnvironment`, `getOnlinePlayers`, `getUniqueId` y `hasPlayedBefore` (si existe el fichero de datos del jugador, como en Bukkit).
- **Mensajes.** Texto legacy con `&` y `§`. Los componentes de Adventure: texto, colores con nombre y RGB, decoraciones, `append`, eventos de clic, y las etiquetas de color y formato de MiniMessage.

**Prueba.** `benchmarks/bukkit_plugins.py` compara Paper 26.3 build 205 con Pumpkin, con un cliente Fabric 26.3 y la sonda `fet-client-probe`. La sonda envía comandos y mensajes de chat y escribe cada mensaje con el estilo que muestra el cliente, venga de un componente o de un código `§`. También se comparan la posición tras los teletransportes y los ficheros que escriben los plugins.

| Plugins (API) | Qué cubre | Valores iguales a Paper |
| --- | --- | --- |
| BetterWarps 3.1 (Bukkit) | Comandos con permiso y mensaje de permiso, `config.yml` y `warps.yml`, teletransporte y persistencia tras reiniciar | 12/12 |
| simplespawn 1.3 y JoinMessage 1.0 (Bukkit, Spigot) | Teletransporte al entrar, `/spawn`, configuración guardada con sus valores por defecto y comentarios, mensajes de primera entrada y de entrada | 10/10 |
| SimpleWarps 1.1 (Bukkit) | Subcomandos, acciones solo para operadores según su configuración, secciones creadas y leídas, `performCommand` | 16/16 |
| TPSpawn 1.3.0 (Paper) | Adventure, planificadores de Paper y Folia, punto de aparición del mundo, enfriamiento y su permiso de omisión | 13/13 |
| Missing Colors 3.1.1 con PuddingAPI (Paper, Spigot) | Dependencia entre plugins con llamadas a las clases del otro, colores y formatos en el chat para operadores, comando de PuddingAPI | 5/5 |

Con First Join Message, Collective y Fabric API en `mods/` de la misma instancia, BetterWarps y Missing Colors dan otra vez 12/12 y 5/5, y el cliente recibe el mensaje de primera entrada del mod: los dos módulos conviven. El de los mods se carga primero, porque el código del host que prepara palabras de un mod fuera de sus llamadas usa el `Runtime` del primer módulo. El host de Bukkit crea las suyas siempre dentro de una llamada o arena de su módulo.

## La API de plugins de Pumpkin frente a los parches del motor

La base `a49be4bee` trae la API de plugins WASM de upstream (`pumpkin-plugin-api`, `pumpkin-wasm-host`, WIT v0.1 y v0.2). Esa API es una vista versionada del sistema de eventos, comandos y permisos de los plugins de Pumpkin, el mismo que el host usa desde Rust. Se revisaron los parches del motor para ver cuáles podrían pasar por ella.

- **Puente Bukkit.** No usa ningún parche del motor: sus comandos, eventos (entrada, salida, chat, movimiento, muerte, reaparición, tick) y permisos van por la API de plugins. Los permisos de `plugin.yml` se registran ahora en el registro de permisos de Pumpkin como `<plugin>:<nodo>`, con su valor por defecto (`op` como cualquier nivel de operador) y sus hijos. `hasPermission` pregunta a Pumpkin, que tiene en cuenta lo que se ha concedido al jugador y su `PlayerPermissionCheckEvent`. El puente conserva `not op`, que Pumpkin no tiene, y la expansión de los hijos, que su registro no hace.
- **Ganchos de mods.** De los 204 parches, la mayoría corrige comportamiento vanilla o carga datos de los JAR, y ninguna API de plugins los cubre. Los que añaden ganchos necesitan datos o momentos que la API no da:

| Gancho | Evento de la API | Por qué no lo sustituye |
| --- | --- | --- |
| `ENTITY_JOIN_HOOK` (NeoForge) | `entity-spawn-event` | Solo se dispara para entidades nuevas, no para las que carga un chunk, y antes de que la entidad esté en el nivel; solo lleva su id. |
| `PLAYER_LOADED_HOOK` (Fabric, Collective) | `player-join-event` | Se dispara antes del mensaje de entrada; el gancho va después, como el `ENTITY_LOAD` de vanilla. |
| `CHUNK_UNLOAD` (Large Ore Deposits) | `chunk-unload-event` | Existe en la API, pero el motor no lo dispara (`World::unload_chunk` no tiene llamadas). |
| `CHUNK_DATA_LOADED` y `CHUNK_DATA_SAVING` | `chunk-load-event` y `chunk-save-event` | No dan acceso a la etiqueta NBT del chunk, donde los mods guardan sus datos. |
| `PLAYER_DROP_HOOK`, `FINISH_USING_ITEM_HOOK` | `player-drop-item-event`, `player-item-consume-event` | Solo llevan el nombre y la cantidad del ítem, no la entidad soltada ni la pila. |
| Mixins (`WIRE_HOOKS`, `ANVIL_RESULT_HOOK`, `END_CITY_LAYOUT`, `SAVE_HOOKS`), generación, registros de bloques | — | La API no expone código interno, generación ni registros. |

Cuando upstream dispare `chunk-unload-event` o añada esos datos, esos ganchos podrán dejar de ser parches. Mientras tanto, se quedan como están.

**Un plugin WASM junto a los mods y los plugins compilados.** El host carga también los plugins WASM de `plugins/` con el `WasmPluginLoader` de upstream y `init_plugins`, como el binario de Pumpkin. `tests/fixtures/wasm-coexistence-probe` es un plugin de la API v0.1 que saluda al entrar, responde a `/wasmping` y concede `bw.use` de BetterWarps desde `PlayerPermissionCheckEvent`. En una instancia con ese plugin, BetterWarps y First Join Message con Collective (escenario `wasm` de `bukkit_plugins.py`, solo Pumpkin):
- al entrar, el cliente recibe el saludo del plugin WASM y el mensaje de primera entrada del mod;
- `/wasmping` responde `pong from wasm`;
- un jugador sin operador puede usar `/warp`, porque el plugin WASM le concede `bw.use` a través del registro de Pumpkin, mientras `/setwarp` sigue prohibido.

Añadir el host WASM destapó que la serie de parches rompía su compilación: `java-dynamic-recipe-book` hizo privados campos de `CRecipeBookAdd`, y `fabric-scoreboard-persistence` añadió un campo privado a `Team` y volvió opcional su color. El binario de upstream (`crates/pumpkin`) no compilaba con la serie, y la CI no lo detectaba porque no construye ese crate. El parche `pumpkin-wasm-host-compat`, el último de la serie, añade `Team::new` y adapta las dos llamadas de los hosts v0.1 y v0.2.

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

### Botín de bóvedas desde JARs Fabric

El lector admite tablas `minecraft:vault`. El motor aislado usa `config.loot_table` y valida la cantidad y los componentes de `config.key_item`. Al generar el botín facilita la posición, el jugador, su suerte y la pila usada como llave. El compilador de botín interpreta `set_enchantments` y probabilidades expresadas como constantes de Minecraft 26.3. La bóveda guarda hasta 128 UUID premiados en `server_data.rewarded_players`. [Parche del motor aislado](experiments/fabric-vault-loot.patch)

La prueba conservó byte por byte `data/backrooms/loot_table/vault/colony_vault.json` de Aria Backrooms 1.1.0, junto a la tarjeta original. La bóveda de ensayo usa los campos `loot_table` y `key_item` observados en las estructuras publicadas. El ensayo añadió `minecraft:plains` a una etiqueta de bioma de la tabla para activar su grupo de tres libros. La referencia de Fabric cargó el JAR íntegro. En Pumpkin, la declaración del portátil conserva su ID y recursos y omite su acción al interactuar.

Un cliente Java 26.3 usó la bóveda en ambos servidores. La llave de prueba vanilla se conservó. La tarjeta de Filament se consumió y la bóveda entregó tres libros con encantamientos del grupo activo y una tarjeta. En los dos ensayos salió también el portátil, cuya probabilidad en el JAR es del 25 %. Ambos servidores rechazaron el siguiente uso del mismo jugador. Pumpkin volvió a rechazarlo tras reiniciar con `PATH` vacío, SimpleJoinMessages desde la caché AOT y sin JVM. La animación y los tiempos de expulsión de Fabric quedan pendientes. [Prueba reproducible](../../benchmarks/filament_vault.py)

### Etiquetas de tipos de entidad desde JARs Fabric

El lector descubre `data/<namespace>/tags/entity_type/` por su ruta. El host resuelve las etiquetas después de registrar los tipos dinámicos de Filament. El mismo resolutor de las etiquetas de ítem y bloque sigue referencias entre JAR, conserva los miembros vanilla y propaga ampliaciones a las etiquetas vanilla que las referencian. Los miembros opcionales ausentes se omiten. Los selectores `@e[type=#…]` y `@e[type=!#…]` y los predicados de tipo consultan el registro de servidor. Los tipos proyectados por Filament conservan su identidad en Pumpkin. [Parche del host aislado](experiments/fabric-entity-type-tags.patch)

La referencia de Fabric usó Aria Backrooms 1.1.0 íntegro. En Pumpkin, un JAR de ensayo incluyó `dunk.json` y los recursos originales de `basic_dunk`, `level_8hand_dunk` y `deathrat`. Un segundo JAR añadió `#example:dunks` con una referencia a `#backrooms:dunk` y un miembro opcional ausente. También añadió `basic_dunk` a `#minecraft:skeletons` y un predicado `example:dunks` con `minecraft:entity_type` igual a `#example:dunks`. [Artefactos fijados](../../worldgen-artifacts.lock)

Tras invocar los tres mobs con la misma etiqueta de puntuación, `execute if entity @e[tag=tag_trial,type=#backrooms:dunk]` contó dos en ambos servidores. La etiqueta anidada también contó dos y sus dos variantes invertidas contaron uno. `#minecraft:undead` contó uno por referencia a `#minecraft:skeletons`. El predicado coincidió con el Dunk y el control `unless predicate` pasó para el Deathrat. Se repitieron las consultas sobre el mismo mundo tras reiniciar. En Pumpkin se conectó un cliente Java 26.3 y se comprobó SimpleJoinMessages desde su módulo AOT. La recarga usó `PATH` vacío y el proceso servidor carecía de JVM.

`check-content-aot` pasó las nueve etiquetas de entidad del JAR íntegro y se detuvo en `data/backrooms/tags/worldgen/structure/ariane_circle_colonies.json`. Quedan la validación en ejecución de las demás etiquetas de Aria y el reemplazo total mediante `replace: true`.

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

### Reglas de camas y anclas por bioma

El host lee `minecraft:gameplay/bed_rule` y `minecraft:gameplay/respawn_anchor_works` en los biomas de los JAR. Pumpkin usa la regla del bioma en la cabecera de la cama y en la posición del ancla. Cuando el bioma omite un atributo, se aplica el de la dimensión. Al reaparecer, el servidor vuelve a consultar las reglas del bloque guardado. Los destinos se recuperan por el ID de la dimensión cargada, incluso cuando el jugador salió desde otro mundo. [Parche del host aislado](experiments/fabric-biome-respawn-rules.patch)

El ensayo copió intacto `data/backrooms/worldgen/biome/agoraphobia.json` de Aria Backrooms 1.1.0 y lo instaló en una dimensión plana de prueba. Una segunda región de la misma dimensión usó `minecraft:plains` como control. Al mediodía, un cliente pudo dormir en `agoraphobia` y conservó su punto de reaparición previo. En `plains`, la cama actualizó el punto de reaparición y rechazó el sueño diurno. El ancla cargada explotó en `plains` y quedó intacta en `agoraphobia`, donde fijó la reaparición. [JAR y hash](../../worldgen-artifacts.lock)

Tras guardar en el Overworld y reiniciar, Fabric y Pumpkin conservaron el destino en `agoraphobia`. Al reaparecer allí, el ancla pasó de dos cargas a una. Al sustituir luego el bioma alrededor del ancla por `plains`, la siguiente reaparición volvió al Overworld y dejó intacta la carga restante. Pumpkin repitió la prueba con SimpleJoinMessages desde caché, `PATH` vacío y sin JVM.

La prueba también detectó que `/fillbiome` podía usar una altura base distinta de la del chunk. El parche calcula la coordenada relativa a partir del chunk y marca los cambios para guardado. El análisis del JAR íntegro avanzó hasta `minecraft:visual/water_fog_end_distance` en el bioma `hadal_zone`. El ensayo de camas y anclas cubre posiciones interiores de ambos biomas.

## Reemplazo de biomas vanilla desde JARs Fabric

Un JAR de datos puede aportar una definición admitida para un bioma existente de `minecraft`. El [registro del host aislado](experiments/fabric-biome-replacements.patch) aplica la definición en el ID original, sincroniza su NBT con el cliente y calcula el orden de generación con sus nuevos elementos. Los biomas añadidos por mods siguen usando los IDs posteriores a los vanilla. El host rechaza los nombres vanilla desconocidos y los ciclos en el orden de generación antes de abrir el mundo.

Dos instancias con la misma semilla fijaron `minecraft:end_barrens` en el End. En la segunda, el lanzador descubrió un JAR que reemplazó su clima, color de agua y elementos de generación. Fabric 26.3 recibió el ID `17` en ambas instancias y los colores RGB `4159204` y `9995221`, respectivamente. Nueve chunks conservaron el nombre `minecraft:end_barrens` en Anvil. El reemplazo generó 144 bloques de roca musgosa en esos chunks. La instancia de control generó cero. El servidor funcionó sin JVM y coexistió con FreshGreeting.

El host reabrió el guardado con la misma definición. Cambiar el color de agua en una copia rechazó la apertura y conservó los hashes de sus 32 archivos.

### Niebla bajo el agua en biomas de JARs Fabric

El lector admite las distancias de inicio y fin de la niebla submarina como valores directos o capas `override`. Conserva las definiciones en el registro que recibe Java 26.3. La misma validación admite el brillo de estrellas, el factor de luz del cielo y el tinte de luz de bloques.

Se copiaron intactas las definiciones `hadal_zone` y `level_7.7` de Aria Backrooms 1.1.0 a dos dimensiones planas de ensayo. La cámara del cliente estaba sumergida. El sondeo leyó el atributo recibido y calculó la distancia con el renderizador de niebla de Minecraft, compensando el factor de visión acuática del jugador. Fabric y Pumpkin coincidieron en 16 bloques y negro `#000000` en `hadal_zone`, y 96 bloques y azul `#3D57D5` en `level_7.7`. Coincidieron también al reabrir los mundos. Pumpkin reutilizó SimpleJoinMessages desde caché con `PATH` vacío y sin JVM. [JAR y hash](../../worldgen-artifacts.lock)

El brillo de estrellas, el factor de luz del cielo y el tinte de luz se comprobaron en el lector. Su representación visual requiere una prueba de cliente.

### Ángulos solares y lunares por bioma

El lector conserva los ángulos del sol y la luna y la fase lunar declarados en el JAR. Acepta valores directos y capas `override`. El cliente recibe la definición original y evalúa los atributos del cielo. El motor aislado consulta primero el bioma para los ángulos posicionales y el brillo lunar. Cuando falta un valor, usa el de la dimensión. [Parche del host aislado](experiments/fabric-biome-celestial-attributes.patch)

Se extrajeron los atributos originales de `level_0.1` y `the_torment` de Aria Backrooms 1.1.0 y se probaron en dimensiones planas. El cliente Java 26.3 leyó los mismos valores en el sondeo que usa el renderizador del cielo en Fabric y Pumpkin. En `level_0.1` midió 180° para el sol y para la luna. En `the_torment` midió 180° para el sol y 40° para la luna, con fase de luna llena. A mediodía, los sensores solares dieron potencia 0 en ambos biomas. El bioma de control sin esos atributos dio 15 en Fabric y 14 en Pumpkin. Todas las medidas se repitieron al reabrir los mundos. Pumpkin reutilizó SimpleJoinMessages desde caché AOT con `PATH` vacío y sin JVM.

Queda por probar la transición visual entre biomas y el efecto del brillo lunar sobre el comportamiento de las entidades. [JAR y hash](../../worldgen-artifacts.lock)

### Campos antiguos en biomas de Java 26.3

Se compararon dos definiciones con el decodificador de biomas de Java 26.3. Al añadir `spawn_costs`, `spawners` y `values` en la raíz, el bioma se volvió a serializar con el mismo resultado. Java lee las apariciones desde `attributes.minecraft:gameplay/natural_mob_spawns`. El lector de compatibilidad conserva los campos antiguos en la definición original y aplica la misma semántica.

Para comprobar el arranque se importaron `spawners` y `spawn_costs` del bioma `level_0.7500bc` a una dimensión plana. Pumpkin comprobó el ID del bioma en un chunk guardado y volvió a abrirlo con SimpleJoinMessages en caché y sin JVM. [JAR y hash](../../worldgen-artifacts.lock)

### Excavadores de cuevas desde JARs Fabric

El lector descubre carvers `minecraft:cave`, valida sus proveedores de altura, grosor y número de puntos de inicio, y conserva sus huellas igual que para los cañones. El host carga la configuración en el excavador de cuevas de Pumpkin.

Se copió intacto `data/backrooms/worldgen/carver/cave.json` del JAR de Aria Backrooms 1.1.0 a una dimensión de ensayo de piedra del End. Una segunda dimensión con la misma semilla 881 usó el mismo terreno y una lista de excavadores vacía. Se compararon los chunks `(0,0)`, `(0,3)`, `(1,4)` y `(-3,-4)` en las dos dimensiones. Fabric 26.3 y Pumpkin excavaron los mismos 4.205 bloques de los 262.144 comparados. El guardado de Pumpkin se conservó bloque por bloque al reabrir con SimpleJoinMessages desde caché y sin JVM.

### Discos de bloques desde JARs Fabric

El host convierte los discos `minecraft:disk` en configuraciones del generador de Pumpkin. Aplica los límites de Java 26.3 de ocho bloques de radio y cuatro de media altura. Reutiliza los proveedores de estado y los predicados de bloques. El lector también admite predicados de fluidos en las reglas del proveedor.

El ensayo copió intactos los recursos de configuración y colocación de `backrooms:deep_eye` de Aria Backrooms 1.1.0. Fabric y Pumpkin generaron dos dimensiones de piedra con semilla 881. Una actuó como control sin la feature. Se compararon las 128 capas de los 49 chunks de cada dimensión. Los dos servidores sustituyeron los mismos 7.493 bloques de piedra por agua y coincidieron en los 3.211.264 bloques examinados. Pumpkin volvió a cargar esos chunks sin JVM y reutilizó la caché AOT de SimpleJoinMessages.

Quedan por probar en partida los discos con materiales de Filament y reglas de fluido. [JAR y hash](../../worldgen-artifacts.lock)

### Hongos gigantes definidos en JARs Fabric

Hybrid lee el predicado del suelo, el radio de la copa y los proveedores de bloques de `huge_red_mushroom` y `huge_brown_mushroom`. El host usa las formas de Pumpkin y aplica los proveedores en el orden de Java 26.3. Las caras de la copa se calculan para los bloques que exponen las propiedades correspondientes. Los desplazamientos de colocación admiten el proveedor `clamped_normal`. [Parche del host aislado](experiments/fabric-datapack-huge-mushrooms.patch)

Con la definición roja original de Aria Backrooms 1.1.0 y su bloque de Filament, la definición marrón de Java 26.3 y una colocación espaciada, Fabric y Pumpkin coincidieron en 405 bloques de cada copa y 108 de tallo. Los 27 chunks comparados incluyeron una dimensión de suelo de piedra que el predicado rechazó. Se compararon nombres y propiedades, tratando la orientación predeterminada que Fabric omite en el guardado como `facing=north`, comprobada en Fabric. El guardado de Pumpkin conservó todos los bloques al reabrir con SimpleJoinMessages en caché y sin JVM.

Con la colocación densa original de Aria, el mismo ensayo registró 2.810 bloques de copa roja en Fabric y 2.817 en Pumpkin, con 55 posiciones distintas al cargar un área de 5×5 chunks y medir sus 3×3 centrales. Al reducir el área cargada, Fabric conservó el resultado y Pumpkin cambió 62 posiciones. Queda pendiente reproducir la interacción entre colocaciones de chunks vecinos. [JAR y hash](../../worldgen-artifacts.lock)

### Follaje y suelo del árbol de The Torment

El host usa el generador `blob_foliage_placer` de Pumpkin para los árboles declarados en JARs. La referencia vanilla `minecraft:soil_beneath_tree` aplica la regla que sustituye el suelo por tierra según su etiqueta. Las alturas de colocación constantes conservan la secuencia aleatoria al resolverse sin muestreo. [Parche de altura constante](experiments/fabric-constant-placement-height.patch)

Se copiaron intactas la configuración y la colocación de `backrooms:the_torment_tree` de Aria Backrooms 1.1.0 a una dimensión de piedra y se generó un control sin el árbol. Al comparar los 18 chunks centrales con semilla 881, Fabric y Pumpkin coincidieron en las ubicaciones de 452 troncos de roble pálido y 90 bloques de tierra. Tras reabrir con SimpleJoinMessages en caché y sin JVM, Pumpkin conservó esos bloques. En la comparación con Fabric, 1.970 hojas diferían en su estado `distance` y una posición tenía una hoja en Fabric y aire en Pumpkin. En el propio guardado de Pumpkin, 632 estados cambiaron entre ambos arranques, incluida esa posición.

#### Estado `distance` de las hojas con los ticks detenidos

Se repitió la comparación del árbol de The Torment con la configuración y la colocación intactas de Aria. El terreno fue el ruido sólido de `backrooms_default`, que coincide entre ambos servidores, y se usaron 36 chunks. Ambos servidores ejecutaron `tick freeze` antes de cargar los chunks, así que ningún tick programado cambió las hojas. Fabric y Pumpkin colocaron los 17.381 troncos y hojas en las mismas posiciones. Coincidió el estado de todas las hojas salvo 200.

El guardado de 26.3 omite las propiedades con su valor por defecto, así que una hoja sin `distance` en la paleta tiene `distance` 7. Dos ejecuciones de Fabric con la misma semilla difirieron entre sí en 52 hojas, la mitad en bordes de chunk, porque el resultado depende del orden en que se decoran los chunks vecinos. 189 hojas difieren de Pumpkin en las dos ejecuciones de Fabric. Esa parte, y no el cálculo de una sola copa, es la diferencia que queda en el follaje.

### Búsqueda de emplazamiento sin obstrucciones durante la generación

El lector admite `minecraft:unobstructed` con el desplazamiento opcional y lo conecta al predicado de generación de Pumpkin. Durante la generación de chunks, Java 26.3 evalúa `isUnobstructed` con el comportamiento predeterminado de `WorldGenRegion`, que permite continuar la búsqueda. La comparación cubre esa fase de generación.

Se conservó intacto el JSON de colocación de `backrooms:level_8hand` y se usó una feature de ensayo que coloca hormigón rojo para marcar el resultado. En 18 chunks, Fabric y Pumpkin coincidieron bloque por bloque y encontraron las mismas 119 posiciones. Pumpkin conservó el resultado al reabrir con SimpleJoinMessages en caché y sin JVM. La plantilla NBT original requiere soporte para escaleras y losas que admiten agua.

### Alturas relativas al nivel del mar

Las estructuras jigsaw, los modificadores de altura y las reglas de superficie resuelven `relative_to_sea_level` con el nivel del mar del generador de la dimensión. El ancla constante conserva la secuencia aleatoria. [Parche del host aislado](experiments/fabric-height-relative-to-sea-level.patch)

Se probó la definición intacta de `deepfallow_corsairs` de Aria Backrooms 1.1.0 con un pool de prueba de una sola losa, semilla 881 y dos dimensiones de ensayo. Para niveles del mar de 48 y 96, el ancla de la estructura es 43 y 91. La pieza resta su ajuste de suelo de un bloque. Fabric y Pumpkin colocaron cuatro losas por dimensión con el mismo estado y las mismas coordenadas, en Y=42 y Y=90. Se verificó también un bloque de ensayo colocado a nueve bloques bajo el nivel del mar y una regla de superficie con umbral relativo. Los resultados coincidieron al reabrir Pumpkin con SimpleJoinMessages en caché y sin JVM.

### Orden de generación de estructuras jigsaw

Las estructuras jigsaw de JARs Fabric se registran con el paso de decoración declarado. El host reconoce los once nombres de Java 26.3 y delega las colocaciones al paso correspondiente del generador de Pumpkin.

Con semilla 881, dos dimensiones de ensayo usaron la misma pieza de losa y una decoración que la reemplaza por hormigón rojo durante `raw_generation`. En cuatro coordenadas por dimensión, Fabric y Pumpkin coincidieron en el resultado. Cuando la estructura se programó en `raw_generation`, la decoración encontró la losa y la reemplazó. Cuando se programó en `surface_structures`, la losa apareció después de la decoración y se conservó. Los estados y posiciones coincidieron al reabrir Pumpkin con el plugin en caché y sin JVM.

### Límites horizontal y vertical de estructuras jigsaw

El lector acepta un límite común o un objeto con límites independientes. Cuando el objeto omite el límite vertical, Java 26.3 usa 4.064 bloques. El host aplica los límites de cada estructura registrada durante la generación de chunks y al colocarla mediante comando. [Parche del host aislado](experiments/fabric-jigsaw-axis-limits.patch)

Con semilla 881, se usó una estructura de ensayo con una pieza central de oro, una extensión horizontal de esmeralda y una extensión vertical de diamante. Un límite común de dos bloques descartó ambas extensiones. Con un solo eje ampliado a ocho bloques apareció únicamente su extensión. Al omitir el límite vertical y ampliar el horizontal aparecieron ambas. Fabric y Pumpkin coincidieron en los estados y las coordenadas de los cuatro casos. Pumpkin conservó los bloques al reabrir con SimpleJoinMessages en caché y sin JVM.

### Listas de procesadores dentro de un pool jigsaw

Los elementos simples y de legado aceptan el ID de una lista registrada, una matriz de procesadores o un objeto con el campo `processors`. Las formas inline se validan y compilan con el mismo código que las listas registradas. [Parche del host aislado](experiments/fabric-inline-jigsaw-processors.patch)

El control usó la lista vacía del pool `agoraphobia` y conservó un bloque de oro en cuatro posiciones. Los otros casos aplicaron dos reglas consecutivas, primero de oro a esmeralda y después de esmeralda a diamante. Fabric y Pumpkin devolvieron los mismos cuatro bloques de diamante para cada una de las tres formas de declarar la lista. Los estados y las posiciones se conservaron al reabrir Pumpkin con SimpleJoinMessages en caché y sin JVM.

### Gravedad y altura en procesadores jigsaw

El procesador `minecraft:gravity` coloca cada bloque sobre el mapa de alturas indicado, más el desplazamiento y su altura dentro de la plantilla. Sin `heightmap` se usa `WORLD_SURFACE_WG`. La regla `minecraft:height_match` compara la altura del bloque ya movido por los procesadores anteriores. Pumpkin procesa todos los bloques de la plantilla antes de colocar el primero, como vanilla, para que la gravedad lea el terreno sin las piezas nuevas. [Parche del host aislado](experiments/fabric-jigsaw-gravity.patch)

Con semilla 881, una plantilla de oro y esmeralda se generó en cinco dimensiones con terreno en Y 23 y mar hasta Y 47. Con `OCEAN_FLOOR` las piezas bajaron del Y 42 al 24 bajo el agua. Con el mapa por defecto y desplazamiento 2 quedaron en Y 50 sobre el mar. Una regla `height_match` hasta Y 40 convirtió en diamante las piezas ya movidas. Sin gravedad, la regla de Y 40 a 50 convirtió las piezas en su altura original. La lista íntegra de `level_7.7` de Aria dejó las piezas en el fondo sin aplicar su regla de Y 1000 a 1088. Fabric y Pumpkin coincidieron en estados y coordenadas en los cinco casos, también al reabrir Pumpkin con SimpleJoinMessages en caché y sin JVM.

El inventario del JAR íntegro supera ahora todos los pools jigsaw. [JAR y hash](../../worldgen-artifacts.lock)

### Nivel de luz del cielo y ciclo de día en dimensiones Fabric

El host lee `minecraft:gameplay/sky_light_level` del tipo de dimensión, con el rango de 0 a 15 de vanilla. Vanilla solo aplica el ciclo de día y de luna cuando los `timelines` de la dimensión incluyen `minecraft:day`. En vanilla eso solo ocurre en el Overworld, con `#minecraft:in_overworld`. Antes Pumpkin aplicaba ese ciclo a toda dimensión con cielo y sin hora fija, también a las trece de Aria, que declaran `#minecraft:universal`. Ahora el nivel de luz, los ángulos del sol y de la luna, la quema de monstruos, las abejas, el crepitante, la flor de ojo y los regalos de gato siguen el ciclo solo cuando la dimensión lo declara. Las etiquetas de `timelines` propias de un mod todavía no se resuelven y cuentan como dimensiones sin ciclo. [Parche del host aislado](experiments/fabric-dimension-day-timeline.patch)

La prueba usó tres dimensiones con cielo y el reloj del Overworld. La de control no declara el atributo, la oscura copia los atributos y `timelines` de `level_7.8` de Aria y la tenue declara el nivel 7. Un predicado `location_check` de luz sobre una celda de aire dio 15, 0 y 7 a mediodía y a medianoche, igual en Fabric y en Pumpkin. Pumpkin repitió los valores al reabrir con SimpleJoinMessages en caché y sin JVM.

Un detector de luz solar en la misma columna dio 0 en ambos servidores en la dimensión oscura. En las otras dos, Pumpkin dio un nivel menos que Fabric, 14 frente a 15 y 6 frente a 7. El motor de luz de Pumpkin resta un nivel de luz del cielo en los bloques que pueden ocluir aunque no llenen la celda, como el detector. El código aplica la misma regla a otros bloques de ese tipo, pero solo se midió el detector. Vanilla decide la oclusión por la forma de cada cara y deja pasar el nivel 15 hacia abajo en esos bloques. Esa diferencia es anterior a este cambio y afecta también al Overworld.

Vanilla decide si la luz del cielo sigue bajando con `ChunkSkyLightSources.isEdgeOccluded`. La luz se detiene si el bloque de abajo atenúa luz o si la cara inferior del bloque de arriba y la cara superior del de abajo cubren juntas toda la cara. Pumpkin exigía además que el bloque no pudiera ocluir. Ahora aplica esa comprobación con las formas de los dos bloques, sin los fluidos, cuando la luz cambia durante la partida. Una prueba unitaria cubre el detector, la piedra, las losas inferior y superior y el aire. A mediodía en el Overworld, un detector colocado al aire libre dio potencia 15 en Fabric y en Pumpkin. La iluminación de la generación aplica la misma regla en cada columna: la luz sigue en 15 hasta la primera arista que ocluye. En una dimensión plana cuya capa superior son detectores, un cliente Java recibió en ambos servidores luz del cielo 15 sobre, en y junto a los detectores, y 0 en la piedra de debajo. [Parche del host aislado](experiments/vanilla-sky-light-edge-occlusion.patch)

Con este cambio, el JAR íntegro de Aria supera los tipos de dimensión. Se detiene en el pool `level_0.5hospitalexit`, que referencia la plantilla `backrooms:level_0/level_0.5hopital_to_1`. El JAR no la incluye por una errata: el archivo se llama `level_0.5hospital_to_1.nbt`.

### Plantillas ausentes en pools jigsaw

Vanilla obtiene la plantilla de cada elemento de pool con `StructureTemplateManager.getOrCreate`. Si el archivo no existe, crea una plantilla vacía, sin bloques ni conectores, y la estructura sigue siendo válida. Antes Pumpkin rechazaba el mod entero. Ahora el perfil acepta la referencia y el host coloca una plantilla vacía en su lugar, como vanilla.

La prueba copió sin cambios el pool `level_0.5hospitalexit` de Aria, su estructura y su conjunto de estructuras. Con semilla 881, `/locate` desde tres puntos devolvió las mismas posiciones en Fabric y Pumpkin: `[0, ~, 32]`, `[256, ~, -416]` y `[-912, ~, 480]`. En otra dimensión, un pool hijo con solo esa plantilla recurrió a su fallback, porque la plantilla vacía no tiene conectores. Los dos servidores colocaron oro, esmeralda y diamante en las mismas cuatro estructuras. Pumpkin repitió posiciones y bloques al reabrir con SimpleJoinMessages en caché y sin JVM.

Con este cambio, el JAR íntegro de Aria supera todas las referencias de recursos. Se detiene en el tipo de dimensión `backrooms:level_3.5`, que ninguna dimensión usa.

### Tipos de dimensión sin usar

Aria declara el tipo `backrooms:level_3.5`, pero su dimensión `level_3.5` usa el tipo `level_3`. Antes Pumpkin rechazaba cualquier tipo que ninguna dimensión usara. Vanilla lo carga como una entrada más del registro, pero lo valida igual que uno usado. Si falta la etiqueta de bloques de `infiniburn` o el reloj de `default_clock`, Fabric rechaza el datapack. Fabric también descarta una etiqueta que nombra un bloque inexistente.

Ahora el perfil acepta los tipos sin usar. Para todo tipo, usado o no, exige que existan su etiqueta `infiniburn` y su reloj `default_clock`. Las etiquetas de bloques pueden repetirse entre JAR, porque vanilla las fusiona. El host descarta los tipos sin usar en lugar de enviarlos al registro del cliente. Ninguna dimensión los lee, salvo que un mod cree dimensiones durante la partida.

La prueba añadió a la de plantillas ausentes una copia del tipo `level_3.5` de Aria, sin dimensión que lo use. Con su reloj y una etiqueta `infiniburn` de bloques vanilla, Fabric y Pumpkin arrancaron y dieron las mismas posiciones de `/locate` y los mismos bloques, también al reabrir Pumpkin sin JVM. Sin la etiqueta ni el reloj, los dos servidores rechazaron el mod. Fabric informó de la etiqueta que falta y Pumpkin de la misma referencia.

Con este cambio, el inventario del JAR íntegro de Aria se completa. El host se detiene al compilar las densidades de `backrooms:backrooms_default`, que usa la función vanilla `minecraft:nether/base_3d_noise`.

### Ruido base vanilla por nombre

Los ajustes `backrooms_default` y `level_8` de Aria referencian por nombre la función vanilla `minecraft:nether/base_3d_noise`. El compilador ya admitía `old_blended_noise` escrito en línea, pero no las funciones vanilla con nombre. Ahora resuelve `minecraft:overworld/base_3d_noise`, `minecraft:nether/base_3d_noise` y `minecraft:end/base_3d_noise` con los parámetros de los archivos del datapack 26.3.

La prueba usó tres dimensiones cuya `final_density` es cada una de esas referencias, con semilla 20261119. Fabric y Pumpkin coincidieron en las posiciones de 4.744, 12.449 y 12.110 bloques sólidos del chunk (1, 1) entre Y=−32 e Y=47. Los resultados se repitieron al reiniciar Fabric y al reabrir Pumpkin con SimpleJoinMessages en caché y sin JVM.

Con este cambio, `backrooms_default` supera las densidades. El host se detiene en su regla de materiales, cuya condición `biome_is` usa la etiqueta `#backrooms:void`.

### Etiquetas de biomas en reglas de materiales

En 26.3, la condición `minecraft:biome` admite en `biome_is` un bioma, una lista o una etiqueta `#namespace:nombre`. El lector solo admitía biomas sueltos. Ahora conserva la etiqueta y el host la expande con los miembros vanilla y los que añaden los mods instalados.

La prueba usó el ruido `minecraft:nether/base_3d_noise` y el bioma fijo `minecraft:the_void`, con semilla 20261119. Una regla probaba primero una etiqueta del mod con `minecraft:plains` y después otra con `minecraft:the_void`. La otra regla probaba la etiqueta vanilla `#minecraft:is_end` y después una lista. Fabric y Pumpkin colocaron oro en las mismas 4.744 posiciones del chunk (1, 1), en las dos reglas. Los resultados se repitieron al reiniciar Fabric y al reabrir Pumpkin con SimpleJoinMessages en caché y sin JVM.

Con este cambio, `backrooms_default` y `level_8` se compilan. El host se detiene en `backrooms:level_7`, cuyo rango vertical queda fuera del contrato del perfil.

### Dimensiones de más de 384 bloques

El tipo `level_7` de Aria mide 1.088 bloques y su ruido 1.024. El perfil limitaba ambos a 384. Ahora acepta los límites de vanilla: altura de hasta 4.064, múltiplos de 16 y `min_y + height` hasta 2.032. El mínimo del ruido sigue entre −128 y 112, porque el generador del motor lo guarda en un `i8`. [Parche del host aislado](experiments/fabric-tall-dimensions.patch)

El motor tenía tres límites fijos para mundos altos:

- Los mapas de alturas usaban siempre 9 bits por columna, que solo llegan a 511. Vanilla usa `ceil(log2(height + 1))` bits: 7 en una dimensión de 80 bloques y 11 en una de 1.088. Ahora el ancho depende de la altura del chunk. Si un mapa cargado tiene otra longitud, se recalcula al cargar, como hace vanilla con `primeHeightmaps`. Antes se descartaba y quedaba vacío.
- La máscara de secciones con ticks aleatorios era un `u32`. Ahora es un `u64`, y las secciones desde la 64 se muestrean siempre, sin el atajo de la máscara.
- Las máscaras de luz del paquete de chunk cabían en un solo `long`, es decir, en 62 secciones. Ahora tienen tantos `long` como hagan falta.

La prueba usó dos dimensiones con `min_y` 0, una de 1.088 bloques con ruido de 1.024 y superficie en Y 1.000, y otra de 80 bloques con superficie en Y 40. Con semilla 20261119, Fabric y Pumpkin coincidieron en los 10.240 bloques sólidos de las secciones muestreadas del chunk (1, 1). Los mapas `WORLD_SURFACE`, `MOTION_BLOCKING` y `MOTION_BLOCKING_NO_LEAVES` guardados coincidieron long a long: 52 longs en la dimensión alta y 29 en la baja. Pumpkin no guarda `OCEAN_FLOOR`, que Fabric sí guarda; esa diferencia es anterior. Los resultados se repitieron al reiniciar Fabric y al reabrir Pumpkin con SimpleJoinMessages en caché y sin JVM. No se conectó ningún cliente a la dimensión alta.

Con este cambio, `level_7` supera el rango vertical. El host se detiene en `backrooms:level_7_sea_floor`, que referencia la función vanilla `minecraft:overworld/offset`.

### Funciones vanilla de forma del Overworld

Los ajustes `level_7` y `level_7.8` de Aria referencian `minecraft:overworld/offset`, `minecraft:overworld/preliminary_surface_level` y `minecraft:overworld/chunk_surface_level`. El lector ya resolvía las funciones de clima, pero no las de forma. Ahora incluye, minificados y sin cambios, los ocho archivos del datapack 26.3 de esa cadena: `offset`, `factor`, `jaggedness`, `depth`, `ridges_folded`, `sloped_cheese`, `preliminary_surface_level` y `chunk_surface_level`. [Archivos](../../src/worldgen/density/vanilla_overworld)

Esas funciones usan operadores nuevos en 26.3. El compilador admite ahora `div` y `find_top_surface` y los pasa a los componentes que el motor ya usa en su Overworld. También acepta celdas de interpolación de 1, 2, 4, 8 y 16 bloques, porque `chunk_surface_level` interpola con celdas de 16 por 1. Vanilla admite cualquier tamaño positivo, pero las celdas del motor deben dividir 16.

La prueba usó dos dimensiones de 384 bloques con el bioma fijo `minecraft:the_void` y semilla 20261119. Una tenía como `final_density` la función `sloped_cheese` del Overworld. La otra era sólida por debajo de `chunk_surface_level`, que encadena `find_top_surface`, `div`, `offset` y `factor`. Fabric y Pumpkin coincidieron en las posiciones de 34.380 y 28.204 bloques sólidos del chunk (1, 1), y en los mapas de alturas guardados. Los resultados se repitieron al reiniciar Fabric y al reabrir Pumpkin con SimpleJoinMessages en caché y sin JVM.

Con este cambio, las densidades de `level_7` se compilan. El host se detiene en su regla de materiales, cuyo `vertical_gradient` usa la semilla `backrooms:void_stone`.

### Semillas propias en gradientes verticales con aleatoriedad legacy

Con `legacy_random_source`, vanilla deriva cada `vertical_gradient` del `String.hashCode` de Java de su `random_name`. Con la aleatoriedad moderna usa el MD5 del nombre. El motor solo conservaba el MD5 y resolvía el hash de Java con una tabla de tres nombres vanilla. Cualquier otro nombre recibía 0, por eso el perfil limitaba las semillas a esos tres. Aria usa `backrooms:void_stone`, `void_stone_floor` y `void_stone_roof` en sus cuatro ajustes de ruido, todos legacy.

Ahora el host registra el hash de Java de cada nombre al compilar la regla, y el motor lo consulta cuando el nombre no está en su tabla. El perfil acepta cualquier semilla. [Parche del host aislado](experiments/fabric-legacy-gradient-seeds.patch)

La prueba usó un gradiente de Y=−30 a Y=10 que coloca oro sobre el ruido `minecraft:nether/base_3d_noise`, con semilla 20261119. Hubo tres casos: `backrooms:void_stone` con aleatoriedad legacy, `minecraft:deepslate` con aleatoriedad legacy y `backrooms:void_stone` con aleatoriedad moderna. Fabric y Pumpkin colocaron oro y piedra en las mismas posiciones del chunk (1, 1) en los tres casos: 3.382, 3.396 y 318 bloques de oro. Las dos semillas legacy dieron resultados distintos entre sí, así que el hash del nombre cuenta. Los resultados se repitieron al reiniciar Fabric y al reabrir Pumpkin con SimpleJoinMessages en caché y sin JVM.

Con este cambio, los cuatro ajustes de ruido de Aria se compilan. El arranque se detiene en la tabla de botín `backrooms:arrow/blue_almond_water`, fuera del contrato de botín.

### Funciones de botín sobre componentes de ítem

Aria usa en 33 entradas de botín seis funciones que cambian componentes del ítem: `set_components`, `set_name`, `set_lore`, `set_custom_data`, `set_potion` y `set_fireworks`. El lector de botín no las admitía y el perfil rechazaba la tabla. Ahora cada función se convierte en ediciones de componente que el motor aplica al generar el botín. [Parche del host aislado](experiments/fabric-loot-component-functions.patch)

Hay tres tipos de edición:

- Fijar o retirar un componente, como hacen `set_components`, `set_name` y `set_lore` con `replace_all`.
- Fusionar un compuesto con el componente actual, como `CompoundTag.merge`. Así funcionan `set_custom_data`, `set_potion` y `set_fireworks` sin explosiones, que conservan el resto del componente.
- Añadir líneas al final, como `set_lore` con `append`.

El perfil comprueba al cargar que el registro de Pumpkin sepa decodificar cada componente. `set_lore` con `insert` o `replace_section`, `set_custom_data` con un SNBT en texto y `set_fireworks` con explosiones siguen fuera del contrato. Las tablas vanilla generadas siguen sin esas funciones, porque sus datos JSON no caben en una tabla estática.

El host también escribía `potion_contents` con el id numérico de la poción, que vanilla no puede leer. Ahora lo guarda por nombre, como vanilla.

La prueba llenó seis cofres con `/loot insert` desde tablas de prueba. Dos eran tablas sin cambios de Aria, `arrow/liquid_pain` y `entity/empress_deathmoth`. Las otras combinaban dos `set_potion` con un `custom_color` intermedio, dos líneas de lore añadidas, dos fusiones de `custom_data` anidado, `set_fireworks` con `set_name`, la retirada `!minecraft:max_stack_size` y `item_name`. Los `Items` guardados de los seis cofres coincidieron en Fabric y en Pumpkin, en frío y al reabrir con SimpleJoinMessages en caché y sin JVM. Pumpkin aún escribe los campos de efecto con su valor por defecto y una lista de explosiones vacía, que vanilla omite y lee igual. La comparación descarta solo esas dos diferencias.

Con este cambio, las tablas de flechas, pociones y mapas de Aria superan el contrato de botín, salvo `colony_map` y `exit_map`, que usan `exploration_map`.

### Mapas de exploración y mapas persistentes

Los mapas `colony_map` y `exit_map` de Aria usan `exploration_map` sobre un `minecraft:filled_map`. En 26.3 la función no comprueba el tipo de ítem. Busca la estructura sin reclamar más cercana de `destination` en un radio de 50 sectores y la reclama. Después aplica al ítem un mapa nuevo centrado en la rejilla de su escala, pinta la vista previa de biomas y añade la decoración `+`. Si no encuentra estructura, deja el ítem sin cambios. [Parche del host aislado](experiments/fabric-exploration-maps.patch)

Faltaban varias piezas en el motor:

- Los mapas solo vivían en memoria y se perdían al reiniciar. Ahora se guardan como en vanilla, en `data/minecraft/maps/<id>.dat` y `last_id.dat`, y se cargan al arrancar.
- El centro del mapa no se ajustaba a la rejilla de `createFresh`. Ahora se ajusta, también en los mapas vacíos y en los de los cartógrafos.
- `minecraft:map_decorations` era un componente vacío que descartaba sus datos. Ahora conserva sus entradas.
- `/loot ... loot <tabla>` solo tenía posición de origen con un jugador como fuente. Ahora usa la posición de la fuente del comando, como el `ORIGIN` de vanilla.

La búsqueda reutiliza la de `/locate` con el criterio de vanilla para mapas: en cada anillo cuenta el primer inicio válido de cada colocación y lo reclama al encontrarlo. La vista previa de biomas muestrea el bioma al nivel del mar sin generar chunks y marca los biomas de `#minecraft:water_on_map_outlines` en naranja y marrón, con el `Mth.sin` de tabla de vanilla. Hay dos diferencias conocidas:

- Pumpkin no conserva inicios de estructura, así que guarda las reclamaciones en `data/pumpkin/claimed_structures.dat` y nunca las pierde. Vanilla las guarda en el chunk del inicio y pierde la de un chunk que ya estaba guardado y nada vuelve a marcar como modificado. En un ensayo, Fabric perdió así una reclamación al reiniciar.
- Vanilla reclama antes la estructura que contiene el punto de origen. Pumpkin no tiene un índice de piezas de estructura y se salta ese paso, que solo cuenta para botín generado dentro de una estructura buscada.

La prueba copió sin cambios la estructura y el conjunto de la salida `level_0.5hospital` de Aria y su tabla `exit_map`, con una etiqueta de prueba como destino. Desde el mismo origen se generaron, con semilla 881:

- dos `exit_map`, que apuntaron a salidas distintas;
- uno con `skip_existing_chunks` desactivado, que volvió a la más cercana;
- uno con una etiqueta vacía, que dejó el ítem sin mapa;
- un mapa de monumento oceánico en el Overworld;
- otro `exit_map` tras reiniciar.

Los ítems de los seis cofres y los cinco archivos de mapa coincidieron en Fabric y Pumpkin: ids, centros, escalas, decoraciones y `last_id`. El mapa de monumento coincidió en sus 16.384 píxeles, 7.764 de ellos pintados. Pumpkin reabrió el mundo con SimpleJoinMessages en caché y sin JVM.

Con este cambio, el botín de Aria se carga entero. El arranque se detiene en la entidad Filament `backrooms:blue_swindlebird`, cuyas etiquetas, comportamientos o propiedades quedan fuera del contrato.

### Etiquetas de entidades Filament

Aria declara `entity_tags` en 22 de sus 37 entidades Filament: `minecraft:fall_damage_immune`, `arthropod`, `undead` e `ignores_poison_and_regen`. Filament añade cada entidad a esas etiquetas de `entity_type` mientras vanilla las carga, con un mixin del cargador de etiquetas. El host las rechazaba. Ahora las añade a las etiquetas de entidad junto con las de los JAR de datos, así que también llegan a las etiquetas que las incluyen, como `sensitive_to_bane_of_arthropods` e `inverted_healing_and_harm`.

La prueba creó dos entidades a partir de `blue_swindlebird` de Aria, sin movimiento propio ni modelo: una con las cuatro etiquetas y otra sin ninguna. Cayeron seis bloques sobre una plataforma. En Fabric y en Pumpkin, la primera perteneció a las cuatro etiquetas y a las dos que las contienen y no recibió daño de caída; la segunda no perteneció a ninguna. Pumpkin repitió el resultado al reabrir con SimpleJoinMessages en caché y sin JVM.

La entidad sin etiquetas perdió 3 puntos de vida en Fabric y 2 en Pumpkin. Un cerdo vanilla dio la misma diferencia de un punto tras caer seis, siete y ocho bloques, así que es un fallo anterior del daño por caída del motor, no de las etiquetas. Se corrigió después; véase la sección siguiente.

Con este cambio, `blue_swindlebird` solo queda fuera del contrato por su movimiento en vuelo.

### Distancia de caída del último tick

Vanilla `Entity.checkFallDamage` suma a la distancia de caída el descenso del tick antes de comprobar si la entidad toca el suelo, así que el tick del aterrizaje cuenta. Pumpkin solo sumaba en los ticks en el aire, y todos los mobs y jugadores recibían un punto menos de daño por caída. Ahora suma primero, como vanilla. [Parche del host aislado](experiments/vanilla-fall-distance.patch)

La prueba soltó un cerdo vanilla, un mob Filament sin etiquetas y otro con `minecraft:fall_damage_immune` desde 6, 7, 8 y 12 bloques sobre una plataforma. Fabric y Pumpkin dejaron la misma vida en los doce casos: 7, 6, 5 y 1 al cerdo, 3, 2 y 1 al mob sin etiquetas, que murió en la caída de 12, y 6 en todos los casos al mob inmune. Pumpkin repitió los resultados al reabrir con SimpleJoinMessages en caché y sin JVM.

### Movimiento en vuelo de entidades Filament

Once entidades de Aria declaran `movement` con `movement_type` y `navigation_type` de tipo `flying`. Filament les asigna el `FlyingMoveControl(maxTurn, hoversInPlace)` y la `FlyingPathNavigation` de vanilla. El host ahora lee `movement` y monta en el mob los mismos controles de Pumpkin que usan los loros. Admite los tipos de movimiento `default` y `flying`, el salto `default` y las navegaciones `ground` y `flying`. Las demás variantes y `pathfindingMalus` siguen fuera del contrato.

Hacía falta también un cambio del motor. Vanilla `FlyingPathNavigation.isStableDestination` exige que el propio bloque sostenga a la entidad. Pumpkin heredaba la regla de tierra, un bloque sólido debajo, así que un volador aceptaba destinos que vanilla descarta. [Parche del host aislado](experiments/vanilla-flying-stable-destination.patch)

La prueba creó dos entidades a partir de `blue_swindlebird` de Aria con paseo `water_avoiding_random_stroll_goal`, una con su movimiento en vuelo y otra sin él, sobre una plataforma. Recibían un punto de daño cada tres segundos para que no se quedaran inactivas sin jugadores. Durante 40 segundos, en Fabric y en Pumpkin, la de tierra se desplazó y la voladora no se movió ni activó `NoGravity`. En vanilla el paseo de tierra no encuentra destinos válidos para un volador, y antes del cambio Pumpkin sí los encontraba. Pumpkin repitió el resultado al reabrir con SimpleJoinMessages en caché y sin JVM.

Con este cambio, las once entidades voladoras de Aria entran en el contrato. El arranque se detiene en `backrooms:camo_crawler`, que usa `melee_attack_goal`.

### Objetivos de ataque de entidades Filament

Aria usa `nearest_attackable_target_goal` en 22 entidades y `melee_attack_goal` en 19. Filament los traduce al `MeleeAttackGoal(mob, speed, followingTargetEvenIfNotSeen)` de vanilla y a una copia de `NearestAttackableTargetGoal` en el selector de objetivos, con `random_interval`, `must_see` y `must_reach`. El host ahora los monta con los objetivos equivalentes de Pumpkin. El tipo atacado se resuelve al crear el mob y se valida tras registrar las entidades, porque puede ser otra entidad Filament, como `backrooms:scit`.

El ataque no llegaba a golpear por un fallo del motor. Vanilla persigue al objetivo con `moveTo(entity)`, una ruta de precisión 0 que termina en el bloque del objetivo. Pumpkin usaba la precisión 1 de un destino en coordenadas y paraba un bloque antes. Con dos entidades de 0,5 de ancho quedaba a 1,33 bloques, fuera del alcance vanilla de 1,328. Ahora `move_to_entity` busca la ruta de precisión 0 en todas las navegaciones, y `MeleeAttackGoal` la usa como vanilla. [Parche del host aislado](experiments/vanilla-entity-path-accuracy.patch)

La prueba puso, sobre una plataforma, un cazador con los dos objetivos de Aria apuntando a una entidad víctima de 1.000 puntos de vida, otra entidad sin objetivos y una segunda víctima. Durante 20 segundos la víctima tuvo la misma vida cada segundo en Fabric y en Pumpkin: perdió 3, el daño de ataque, en el primero y nada más. La segunda víctima no perdió vida. Pumpkin repitió la secuencia al reabrir con SimpleJoinMessages en caché y sin JVM.

Con este cambio, el arranque se detiene en `backrooms:clump`, que usa `break_door_goal`.

### Demás objetivos de entidades Filament

El host monta ya el resto de objetivos que usa Aria:

- `break_door_goal` es el `BreakDoorGoal` de vanilla, con `door_break_time` y `valid_difficulties`.
- `hurt_by_target_goal` es el `RevengeGoal` de Pumpkin. En Filament, la lista `alert_others` nombra los tipos a los que no se avisa, y se avisa a todo mob cercano de su clase Java, es decir, a cualquier entidad Filament. Un parche del motor añade a `RevengeGoal` un criterio propio para elegir a quién avisar. [Parche del host aislado](experiments/filament-goal-hooks.patch)
- `stroll_through_village_goal` es una copia del `StrollThroughVillageGoal` de vanilla: de noche y cerca de una aldea, el mob camina hacia su interior.
- `tempt_goal` es el `TemptGoal` de Pumpkin, con los ítems y etiquetas de ítems de Filament, también etiquetas de mods como `backrooms:tempt/samantha`. El mismo parche añade un constructor con predicado.
- `look_at_mob_goal` admite cualquier tipo como objetivo, como `backrooms:male_deathmoth`, y no solo al jugador.

Los tipos objetivo se comprueban tras registrar las entidades.

La prueba solo comprobó `break_door_goal`. Un cazador con los objetivos de ataque y `break_door_goal` quedó separado de su víctima por una puerta de roble, en dificultad difícil. Durante 70 segundos, ni en Fabric ni en Pumpkin se movió el cazador ni se rompió la puerta. Filament no activa `setCanOpenDoors` en la navegación, así que la puerta cerrada bloquea la ruta. Pumpkin repitió el resultado al reabrir con SimpleJoinMessages en caché y sin JVM. La prueba no ejerce el objetivo en sí. Tampoco se compararon con Fabric `hurt_by_target_goal`, `stroll_through_village_goal` ni `tempt_goal`, que necesitan atacantes, aldeas o jugadores.

Con este cambio, todos los objetivos de Aria entran en el contrato. El arranque se detiene en `backrooms:duller`, cuyo tipo visible es `minecraft:wither_skeleton`.

### Tipos visibles de entidades Filament

Polymer muestra al cliente cada entidad Filament con el tipo vanilla de su `entity_type`. Treinta y tres entidades de Aria usan `block_display`, que lleva el modelo animado. `duller` se muestra como `wither_skeleton`, `strangespider` como `cave_spider`, y `human` y `skin_stealer` como `mannequin`, en los cuatro casos sin animación y con el modelo vanilla. El host ahora registra cada entidad con su tipo Java visible. Admite `block_display`, cualquier mob vanilla y `mannequin`. Un tipo distinto de `block_display` con animación sigue fuera del contrato, porque el modelo no se proyectaría.

No se conectó ningún cliente a estas cuatro entidades. Queda sin comprobar que los metadatos que envía Pumpkin encajen con esos tipos en el cliente.

Con este cambio, las 37 entidades de Aria entran en el contrato. El arranque se detiene en el ítem `backrooms:firesalt`, cuyo comportamiento `filament:snowball` queda fuera del contrato.

### Comportamientos de uso de ítems Filament

Cinco ítems de Aria hacen algo al usarse. `hermes_device`, `laptop`, `squirt_gun` y `xenon_marble` usan `filament:item_interact_execute`, y `firesalt` usa `filament:snowball`. Pumpkin construye el registro de comportamientos de ítems al crear el servidor y no admitía añadidos del host. Un parche del motor añade un registro de comportamientos de ítems dinámicos, que el host instala antes de crear el servidor. También añade a la bola de nieve un aviso de impacto con el lanzador, el punto y la entidad alcanzada. [Parche del host aislado](experiments/filament-item-behaviours.patch)

El host reproduce el código de Filament:

- `item_interact_execute` ejecuta sus comandos con la fuente del servidor, con el jugador como entidad y en su posición, con todos los permisos y sin salida. Con `console` toma también su rotación. Cuenta el uso del ítem, reproduce el sonido configurado y, con `consumes`, gasta un ítem incluso en modo creativo, como Filament. Sin `consumes`, `damages` resta un punto de durabilidad con `hurtAndBreak`, salvo en creativo. Ambos actúan sobre el ítem que queda en la mano tras los comandos.
- `snowball` lanza una bola de nieve con la potencia y la imprecisión del ítem y gasta uno salvo en creativo. Al chocar con un bloque ejecuta `hit_command`, y al alcanzar una entidad ejecuta `entity_hit_command` o, si falta, `hit_command`, con `%target%` sustituido. Lo hace como el lanzador y en el punto de impacto si `execute_at_hit` está activo.

La `durability` de Filament se traduce en `max_damage`, `damage` 0 y una pila de un solo ítem, como `Item.Properties.durability`.

No se comparó con Fabric. Los cinco comportamientos dependen de que un jugador use el ítem, y no se conectó ningún cliente. La bola de nieve se muestra al cliente como una bola de nieve vanilla, no con el modelo del ítem.

Con este cambio, los 35 ítems de Aria entran en el contrato. El arranque se detiene en la plantilla `backrooms:level_8/level_8hand`, cuyo estado `minecraft:red_concrete_stairs` queda fuera del contrato.

### Agua en plantillas de la feature `template`

La feature `level_8hand` de Aria coloca en las cuevas de `level_8` una plantilla con escaleras y losas de hormigón rojo, que admiten agua. Vanilla coloca las plantillas de la feature `minecraft:template` con `StructureTemplate.placeInWorld` y aplica el agua por defecto en dos pasos:

- Un bloque que admite agua y cae sobre agua fuente queda empapado. Si no había agua fuente, queda pendiente.
- Después, cada bloque pendiente toma el agua de una fuente vecina, arriba o en los cuatro lados, que la propia plantilla no haya puesto. Esto se repite mientras cambie algo.

El host rechazaba esos estados. Ahora los admite, y un parche del motor aplica los dos pasos en la feature. Las entidades de bloque siguen fuera del contrato. [Parche del host aislado](experiments/vanilla-template-waterlogging.patch)

La prueba usó la plantilla de Aria con piedra en lugar de su musgo Filament y rotación fija. La colocó seis veces por chunk en tres dimensiones con suelo de piedra hasta Y 40: una con mar hasta Y 64, otra hasta Y 50 y otra seca. Con semilla 20261119, Fabric y Pumpkin coincidieron en las 217 escaleras y losas de la dimensión sumergida y en las 217 de la seca, con su estado de agua. En la de mar hasta Y 50 coincidieron 217, pero Pumpkin conservó cuatro losas que en Fabric tapó la piedra de otra plantilla, colocada desde un chunk vecino. Es la diferencia del orden de colocación entre chunks, todavía pendiente, y no del agua. Pumpkin repitió los resultados al reabrir con SimpleJoinMessages en caché y sin JVM. La plantilla no tiene escaleras contiguas a la misma altura, así que la forma de las escaleras no dependía de sus vecinas. El cálculo de forma por vecinos de vanilla sigue sin aplicarse en esta feature.

Con este cambio, la feature `level_8hand` entra en el contrato. El arranque se detiene en la dimensión `backrooms:agoraphobia`, cuya etiqueta `infiniburn` es propia del mod.

### Etiquetas `infiniburn` propias y arranque de la instancia de Aria

Las dimensiones de Aria declaran `#backrooms:infiniburn_backrooms`. Vanilla acepta cualquier etiqueta de bloques en `infiniburn`, y el fuego sobre un bloque de esa etiqueta no se apaga. El host solo aceptaba las tres etiquetas vanilla. Ahora acepta cualquier etiqueta, y el perfil comprueba que exista. Un parche del motor consulta esa etiqueta cuando el fuego decide si se apaga. [Parche del host aislado](experiments/fabric-dimension-infiniburn.patch)

La instancia real de Aria incluye Filament 1.8.12, Polymer 0.18.7 y Fabric API. Filament y Polymer son bibliotecas Java, y el perfil las rechazaba. El host ya reimplementa lo que hacen en el servidor: Filament carga bloques, decoraciones, ítems y entidades, y Polymer los muestra al cliente como contenido vanilla. Ahora el perfil acepta esos dos JAR exactos, identificados por su hash en el [inventario fijado](../../worldgen-artifacts.lock), y no ejecuta su código. Los datos propios de Filament son una receta igual que la de tinte de armaduras de vanilla y una etiqueta de ítems vacía, así que el host no los carga.

Con semilla 881, la instancia con los cuatro JAR y SimpleJoinMessages arrancó sin JVM y con `PATH` vacío en la reapertura. En compilación de depuración estuvo lista en 27,9 s en frío y en 27,7 s en caliente, ya con el módulo AOT reutilizado. La memoria residente fue de 284 y 280 MiB tras 20 s. `/locate structure #backrooms:exit` dio las mismas salidas en ambas ejecuciones en `level_0`, `level_1` y `level_7`. No se comparó con Fabric el comportamiento del fuego. Las posiciones de esas salidas se compararon después, en la prueba de `/execute store`.

El arranque ejecuta la función de carga de Aria. Pumpkin rechaza su línea `execute store result storage`, porque `/execute store` solo admite marcadores. Aria usa ese destino al viajar entre dimensiones, en el dispositivo Hermes y en la intensidad del parpadeo de luces, y usa el destino `bossbar` en la barra del jefe.

### `/execute store` hacia almacenamiento, entidades, bloques y barras de jefe

Pumpkin ya admitía `execute store result|success score`. Un parche del motor añade los destinos `block`, `entity` y `storage`, con ruta NBT, tipo y escala, y el destino `bossbar` con `value` o `max`, como `ExecuteCommand.storeData` y `storeValue` de vanilla. El valor se multiplica por la escala y se convierte como en Java: `byte` y `short` pasan por `int`, así que los valores fuera de rango dan la vuelta. Igual que vanilla, un fallo al escribir el valor se ignora, y un bloque sin entidad de bloque o una barra inexistente rechazan el comando antes de ejecutarlo. [Parche del host aislado](experiments/vanilla-execute-store-data.patch)

La prueba usó la instancia de Aria con Filament, Polymer y Fabric API y semilla 20261119. Envió 39 comandos por consola a Fabric 26.3 y a Pumpkin, en frío y al reabrir con el módulo AOT reutilizado y un mundo nuevo. Fabric y Pumpkin guardaron los mismos valores:

- `44b` y `24464s` para 300 en `byte` y 300 × 300 en `short`, `150d` con escala 0,5 en `double`, `30f` con escala 0,1 en `float` y `-900L` con escala −3 en `long`.
- `1` con `success`, `300` en la ruta anidada `nest.deep` y `0` y `0b` para un marcador inexistente.
- 300 como máximo y como valor de una barra de jefe, y el mismo error para una barra inexistente.
- `3f` en la salud de un cerdo con escala 0,01 y `300` en `cooking_total_time` de un horno. Un bloque sin entidad de bloque dio el mismo error.
- `40` en `backrooms:flickering distance`, que escribe la función de carga de Aria.

`/locate structure #backrooms:exit` dio las mismas salidas en `level_0`, `level_1` y `level_7`: `[0, ~, 48]`, `[2672, ~, 1680]` y `[80, ~, 16]`. La plantilla Fabric de las pruebas desactiva `generate-structures`, y la prueba la activó. Los textos difieren en tres detalles ya conocidos de Pumpkin: escribe el nombre del objetivo sin corchetes, omite `.0` en los decimales enteros y no informa del tiempo de búsqueda.

### Viajes de Aria con un cliente real

Un cliente Java 26.3 con Fabric Loader recorrió con la instancia de Aria los cuatro viajes del mod, en Fabric 26.3 y en Pumpkin, con semilla 20261119:

- Entrar en un `backrooms:enterance_block`: la función de tick lleva al jugador a `level_0` a la altura 16, guarda su inventario en `backrooms:front_rooms_inv` y lo vacía.
- Volver con `backrooms:exit_block` a la altura de los ojos: el jugador aparece en el Overworld sobre el suelo. Un `item_returner` en su posición contiene los tres diamantes, y el almacenamiento queda vacío.
- Usar el dispositivo Hermes con sus marcadores: el jugador pasa a `level_1` en las coordenadas guardadas, y el dispositivo pierde un punto de durabilidad.
- Poner `backrooms:level_2_enter` a la altura de los ojos: el jugador pasa a `level_2` a la altura 16.

Pumpkin repitió los cuatro viajes y conservó el jugador en `level_2` al reabrir con SimpleJoinMessages en caché y sin JVM. La prueba corrigió estos fallos de Pumpkin:

- El cliente rechazaba los biomas de Aria porque el host enviaba sus atributos de servidor, como `minecraft:gameplay/natural_mob_spawns` con entidades del mod. Ahora solo envía los atributos sincronizados de vanilla, es decir, los visuales, los de audio y cinco de juego.
- Los iconos de los avances, los resultados del libro de recetas y los ingredientes viajaban con el identificador interno de los ítems de Filament, y el cliente se desconectaba. Ahora viajan como el ítem que el cliente conoce. [Iconos](experiments/filament-template-item-projection.patch) · [Recetas](experiments/filament-recipe-display-projection.patch)
- Las criaturas de Filament que el cliente ve como `mannequin` recibían el byte de `Mob` en el campo 15, que en `Avatar` es la mano principal. Ahora solo reciben los campos de `LivingEntity`. [Parche](experiments/filament-mannequin-metadata.patch)
- Resistencia 255 desbordaba el nivel del efecto y detenía el hilo del mundo. Ahora el cálculo se hace con enteros, como en vanilla, y Saturación también satura. [Parche](experiments/vanilla-effect-amplifier-overflow.patch)
- `execute if data` y `unless data` fallaban con una ruta sin coincidencias. Ahora cuentan coincidencias como `checkMatchingData`. [Parche](experiments/vanilla-execute-data-count.patch)
- El bioma de una altura fuera del chunk era el primero del registro, que es de Aria, y el mod devolvía al jugador a `level_0` desde la altura 10.000. Ahora se ajusta la altura al chunk como en `getNoiseBiome`. [Parche](experiments/vanilla-biome-height-clamp.patch)
- `execute if biome` en un chunk sin cargar devolvía llanuras, y Aria sacaba al jugador de su dimensión al reconectar. Ahora consulta la fuente de biomas, como `getUncachedNoiseBiome`. [Parche](experiments/vanilla-unloaded-chunk-biome.patch)
- Un teletransporte a otra dimensión desde una función terminaba después del tick, y el tick siguiente aún veía al jugador en la dimensión anterior. Ahora el hilo del tick espera el cambio, como `changeDimension`. [Parche](experiments/vanilla-synchronous-dimension-teleport.patch)

Tras corregir los límites de altura de las piezas jigsaw, descritos más abajo, la llegada a `level_0` y a `level_2` coincide con Fabric en posición y en los bloques que la rodean. El objeto del botín de regreso es aleatorio en ambos servidores, y el cliente de Fabric no cae en chunks que aún no ha recibido. El cliente se conectó con la aceptación del paquete de recursos ya configurada en `servers.dat`.

### Tipos visibles e ítems de Aria con un cliente

Con el mismo cliente, en `level_0`, se invocaron sin IA `backrooms:strangespider`, `backrooms:human`, `backrooms:skin_stealer` y `backrooms:duller`. En Fabric y en Pumpkin el cliente mostró las mismas entidades vanilla, `cave_spider`, dos `mannequin` y `wither_skeleton`, y siguió conectado. Usar `backrooms:xenon_marble` lo gastó en ambos servidores. Usar `backrooms:laptop` abrió en ambos el diálogo `backrooms:wiki`, que el cliente mostró como `MultiButtonDialogScreen`, y subió la cordura. La subida medida fue de 219 y 162 puntos, porque las funciones de tick de Aria la reducen entre ambas lecturas. Con dos `backrooms:gray_almond_water` en la otra mano, la pistola de agua dio en ambos servidores una `tipped_arrow` y gastó una. Mirando hacia abajo, `backrooms:firesalt` lanzó su bola de nieve. Al chocar, la función de Aria invocó en `level_0` una dinamita sin mecha, y en ambos servidores la explosión quitó el bloque bajo el jugador y quedó una sal de fuego.

La comprobación de esos recuentos usa `[count=1]`. Vanilla lo admite como pseudocomponente y pseudopredicado, con un entero o `{min, max}`, y Pumpkin lo rechazaba como componente desconocido. Ahora lo admite. [Parche del host aislado](experiments/vanilla-item-predicate-count.patch)

### Avances y combate de Aria con un cliente

Con el cliente en `level_0`, poner `backrooms:void_stone` bajo sus pies concedió en ambos servidores el avance `backrooms:objects/void_stone`, cuyo criterio es `minecraft:stepping_on`. Recibir una canica de xenón concedió `backrooms:objects/xenon_marble`, por `minecraft:inventory_changed`. Con una espada de hierro, el cliente atacó a un `backrooms:strangespider` sin IA, y la salud bajó de 15 a 9 en Fabric y en Pumpkin.

Aria pone a 0 el coste de reparación de todo el inventario cuando cambia dentro de un bioma de `#backrooms:backrooms`, con un avance `inventory_changed` cuya recompensa aplica `set_components`. En `level_0`, una espada de hierro con `repair_cost` 5 en la barra rápida y una de oro con 7 en el inventario quedaron con coste 0 en ambos servidores.

### Orden de las estructuras que se solapan en un chunk

Vanilla guarda en cada chunk las referencias de una estructura en un `LongOpenHashSet` de fastutil. `createReferences` añade los chunks de origen recorriendo x y, dentro, z. `applyBiomeDecoration` coloca los orígenes en el orden en que recorre ese conjunto, así que un origen posterior sobrescribe a uno anterior. Pumpkin colocaba primero el origen del propio chunk y después los demás por regiones de colocación. Un parche del motor reproduce la tabla de fastutil, con su mezcla, su sondeo lineal, su crecimiento y su recorrido, y coloca los orígenes en ese orden. Tres ensayos con radios de 1, 2 y 8 chunks dieron el mismo orden que fastutil 8.5.18. Las 317 pruebas de `pumpkin-world` siguen pasando. [Parche del host aislado](experiments/vanilla-structure-reference-order.patch)

El orden no explica la diferencia de `level_0`. En la capa de altura 16 del chunk `(0, 0)`, Fabric genera una cuadrícula de salas con columnas cada cuatro bloques, y Pumpkin generaba ocho filas macizas y otra distribución de muros.

### Límites de altura de las piezas jigsaw

El origen de `backrooms:level_0` en el chunk `(0, 0)` coincidía con Fabric: la plantilla `level_0_start` con giro de 180 grados en la caja `(-14, 15, -14)` a `(0, 20, 0)`. Fabric le añadió 34 piezas, y Pumpkin ninguna. Vanilla limita las piezas jigsaw con la altura de la dimensión, que en `level_0` va de 0 a 63. Pumpkin usaba la altura del ruido, de 0 a 15, que solo debe recortar los proveedores de altura, así que ninguna pieza de 15 a 20 cabía. Ahora el muestreador de altura del ruido da los límites de la dimensión, como el `LevelHeightAccessor` del chunk. [Parche del host aislado](experiments/vanilla-jigsaw-world-limits.patch)

Con el cambio, las 57 estructuras que alcanzan el chunk `(0, 0)` tienen en Pumpkin las mismas piezas, en el mismo orden, que Fabric guarda en el chunk, y las 256 posiciones de la capa de altura 16 y la columna de 12 a 15 coinciden. La consulta espera a que el chunk termine de generarse, porque `forceload` genera en segundo plano en Pumpkin y de inmediato en Fabric. Las 317 pruebas de `pumpkin-world` siguen pasando.

## Audio y partículas ambientales de biomas Fabric

El lector admite los sonidos de bucle, ambiente ocasional y adicionales de `minecraft:audio/ambient_sounds`. También admite listas de partículas simples y el modificador `append` de `minecraft:visual/ambient_particles`. El host valida las referencias con los registros de Pumpkin y transmite los atributos originales en el NBT del bioma. El cliente evalúa los efectos ambientales.

Un JAR de prueba conservó los atributos de audio y partículas del bioma `nullscape:shadowlands` publicado. En un chunk del End con ese bioma, el cliente Fabric 26.3 confirmó el bucle `minecraft:ambient.warped_forest.loop`, el sonido ambiental ocasional `minecraft:ambient.soul_sand_valley.mood`, su sonido adicional con probabilidad `0.0111` y la partícula `minecraft:ash` con probabilidad `0.08`. El host funcionó junto a FreshGreeting con `PATH` vacío y sin JVM.

La prueba aisló los efectos ambientales de la aparición de criaturas y la decoración. Un sonido desconocido y una partícula que requiere parámetros rechazaron el arranque antes de modificar el guardado.

### Sonidos y música declarados dentro del bioma

El lector conserva los eventos `{"sound_id":"namespace:id"}`, incluido el campo opcional `range`, en el NBT que recibe el cliente. El paquete generado incluye las entradas de `sounds.json`, sus referencias a otros eventos y los archivos Ogg necesarios. El host busca estos recursos en los JAR de generación admitidos y diagnostica referencias ausentes o definiciones en conflicto antes de abrir la partida.

La referencia Fabric 26.3 arrancó con Aria Backrooms 1.1.0 íntegro y el cliente recibió una copia de sus archivos de audio originales. El ensayo de Pumpkin usó una dimensión plana con el bioma `backrooms:agoraphobia`, conservó los atributos de audio y visuales y omitió las dos reglas de juego del bioma. Un segundo JAR aportó el banco de sonidos y sus clips. El cliente Pumpkin descargó el paquete por el puerto Java. [JAR y hash](../../worldgen-artifacts.lock)

Los dos clientes abrieron los tres Ogg y obtuvieron los mismos SHA-256 que los archivos del JAR publicado. Minecraft puso en reproducción el bucle `backrooms:ambient.backrooms.buzzing` al visitar el bioma y al reabrir el mundo. En ambos arranques, las pistas de supervivencia y creativo coincidieron, con intervalos de 12.000 a 24.000 ticks y reemplazo de la música en curso. La prueba observó el bucle con el motor de audio de Minecraft y un dispositivo virtual. Pumpkin reutilizó SimpleJoinMessages desde caché, con `PATH` vacío y sin JVM.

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

El inventario de Aria Backrooms 1.1.0 cargó el criterio original de `hippocrates_1`. Las etiquetas personalizadas se publican en el registro que consulta este criterio. Quedan las listas de estructuras y una prueba con un avance de Aria que use una etiqueta. [Etiquetas de estructuras](#etiquetas-de-estructuras-desde-jars-fabric) · [JAR y hash](../../worldgen-artifacts.lock)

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

Un cliente Java 26.3 recibió la misma entidad principal `block_display` que en Fabric, en la misma posición antes y después del reinicio. Las piezas y el paquete se verificaron en el ensayo de [proyección del modelo](#proyección-de-las-piezas-de-filament). El ensayo fija `NoAI` para medir la persistencia. La comparación del comportamiento de las metas en movimiento sigue pendiente. La tabla de botín se excluyó del JAR de ensayo y depende de otros ítems originales. El inventario del JAR completo avanza a `data/backrooms/filament/item/blue_almond_water.json`.

#### Paquete de recursos de los blueprints de Filament

El host resuelve el modelo del JAR, incluida la entrada seleccionada por el overlay, y genera `filament-resource-pack.zip` en el directorio de la instancia. El compilador procesa blueprints de Animated Java con grupos separados del outliner, a partir de 1.10.1. Genera los modelos de los grupos, sus definiciones de ítem, las texturas PNG embebidas y las variantes con sustitución de textura. El ZIP se escribe después de adquirir el bloqueo del mundo y cada modelo referenciado se procesa una vez por arranque.

Con Aria Backrooms 1.1.0 íntegro en Fabric, se habilitó el alojamiento automático de Polymer para generar el ZIP de referencia. El host nativo procesó un JAR de ensayo con las declaraciones y blueprints originales del Dunk y el Deathrat. Coincidieron 44 archivos de recursos, incluidas las siete partes del Dunk, las seis partes del Deathrat, su variante `hurt` y las texturas PNG. La comparación usa el valor de 32 bits con el que Minecraft lee la geometría y compara las imágenes byte por byte. El mismo ensayo verificó ambos UUID y atributos tras reiniciar con SimpleJoinMessages desde caché y con `PATH` vacío. El proceso del servidor no cargó una JVM. [Comparador con `--reference-pack`](../../benchmarks/filament_entity.py) · [Importador BIL 2.2.2](https://github.com/tomalbrc/blockbench-import-library/tree/v2.2.2%2B26.3)

#### Proyección de las piezas de Filament

El compilador conserva la pose de reposo de cada grupo a partir de sus orígenes, rotaciones y jerarquía. El host envía cada pieza como un `item_display` Java que usa el modelo generado. El seguimiento del dueño determina qué clientes reciben las piezas y retira sus IDs junto con la entidad principal. Las piezas existen en el cliente, y el servidor guarda y simula la entidad principal. Los cambios de posición y orientación actualizan la proyección. [Parche del motor aislado](experiments/filament-entity-projection.patch)

Los siete identificadores de modelo del Dunk coincidieron con los observados en Fabric y Polymer antes y después de reabrir el mundo. Con el ZIP de Pumpkin activado como paquete local, el cliente Java 26.3 resolvió los siete modelos del Dunk y los seis del Deathrat antes y después de reiniciar. Al teletransportar al Dunk un bloque, las siete piezas se movieron con él. Al matarlo, desaparecieron sus piezas y las seis del Deathrat siguieron visibles. El ensayo mantuvo la IA desactivada. [Sonda de cliente](../../tests/fixtures/filament-entity-client/FilamentProbe.java) · [Comparador](../../benchmarks/filament_entity.py)

Para reproducir la inspección, compila la sonda con Java 25, el cliente 26.3 y sus bibliotecas, Fabric Loader 0.20.1, y Fabric API 0.166.2+26.3. Empaqueta `FilamentProbe.class` con el `fabric.mod.json` de la sonda. El programa de `--client-command` recibe el puerto y el nombre de jugador. Desde su directorio de trabajo debe instalar la sonda en un directorio de juego nuevo `game/` y lanzar el cliente con `-Dpumpkin.flight.action="$PWD/game/flight.action"` y la conexión a `127.0.0.1`. Para ejecutar la prueba sin intervención, configura «Paquetes de recursos del servidor» en «Activados» para esa dirección y puerto en la lista de servidores del cliente.

#### Entrega del paquete por el puerto Java

El host ofrece el ZIP generado durante la conexión Java 26.3. Forma la URL con la dirección y el puerto del saludo y el SHA-1 del archivo. Las peticiones `GET` y `HEAD` del paquete y el tráfico Minecraft comparten el mismo puerto. El host transmite el ZIP desde disco. Si hay una URL explícita de paquete habilitada en `pumpkin.toml`, Java recibe la oferta configurada. [Parche del motor aislado](experiments/filament-resource-pack-delivery.patch)

En dos arranques con SimpleJoinMessages sin JVM, dos clientes nuevos descargaron el mismo ZIP por HTTP y resolvieron los 13 modelos del Dunk y del Deathrat. El registro de descarga del cliente confirmó el puerto del juego, la ruta y el SHA-1. La prueba también comprobó la descarga exacta, `HEAD`, una ruta inexistente y una consulta de estado de Minecraft cuyo primer byte coincide con el de `GET`. Sin JAR de Filament, la consulta de estado siguió funcionando y el servidor dejó de ofrecer el ZIP de una ejecución anterior. [Prueba reproducible](../../benchmarks/filament_entity.py)

#### Animaciones de entidades desde el blueprint de Filament

El crate de compatibilidad lee los nombres de `idle_animation` y `walk_animation` de la declaración de entidad. Convierte las pistas numéricas del blueprint a poses a 20 Hz al cargar el JAR. El host elige la pista mediante el desplazamiento horizontal de la entidad, conserva su posición al alternar y envía los cambios de transformación por pieza al cliente Java. El adaptador usa los nombres y la jerarquía de cada blueprint.

Fabric 26.3 con Aria Backrooms 1.1.0 íntegro y Pumpkin con un JAR de ensayo que conserva los recursos originales del Dunk y el Deathrat se probaron con la misma sonda Java 26.3. En ambos, la traslación vertical de la pieza del cuerpo llegó a −0,615 en reposo. Tras activar la IA, el Dunk se desplazó más de medio bloque y el componente `m12` de la pata delantera recorrió de −0,38268 a +0,38268. El suelo continuo y un jugador cercano en creativo mantienen al mob en condiciones de iniciar su objetivo de paseo. La prueba de Pumpkin midió las poses tras reiniciar con `PATH` vacío y SimpleJoinMessages desde la caché AOT. En ambos arranques, el cliente descargó el paquete y el servidor funcionó sin JVM. [Prueba con `--animation`](../../benchmarks/filament_entity.py) · [Sonda de cliente](../../tests/fixtures/filament-entity-client/FilamentProbe.java)

El compilador admite interpolación lineal, escalonada y Catmull–Rom, escala uniforme y modos `once`, `hold` y `loop`. La equivalencia en cliente se ha medido para las dos pistas del Dunk. Las expresiones MoLang, los efectos, los retardos, la escala no uniforme y los cambios de variante durante la partida quedan pendientes. Si la pista activa queda fuera del contrato, el host emite un diagnóstico al cargarla y usa la pose de reposo.

#### Tinte de daño de entidades de Filament

El adaptador toma el estado de daño de la entidad simulada por Pumpkin. Prepara los metadatos de color al cargar las piezas del blueprint y envía los cambios al cliente cuando comienza o termina el tinte. Cada pieza conserva su identificador de modelo y sus transformaciones durante el golpe.

Con el JAR íntegro en Fabric 26.3 y los recursos originales del Dunk en el JAR de ensayo de Pumpkin, la sonda registró en cada una de sus siete piezas la transición blanco → `0xff7e7e` → blanco al aplicar un punto de daño. La sonda verificó los identificadores exactos del paquete y una muestra por pieza y tick del cliente. En Pumpkin, la prueba se realizó tras reiniciar con `PATH` vacío y SimpleJoinMessages desde caché AOT, junto con las comprobaciones de animación, colisión e interacción. Quedan por medir la secuencia con daño letal y el aspecto durante una conexión en mitad del golpe. [Prueba con `--hurt-tint`](../../benchmarks/filament_entity.py)

#### Cajas de interacción de entidades de Filament

La proyección crea un `minecraft:interaction` en los pies de cada mob con modelo animado y sincroniza el ancho y alto desde las dimensiones que calcula Pumpkin. El seguimiento del mob controla el envío y la retirada de la caja. El parche resuelve el ID visible para los jugadores que siguen a su dueño y utiliza el manejo de ataques e interacciones del motor, incluida la comprobación de alcance. Los ataques Java 26.3 cuyo objetivo se acaba de retirar se descartan como en vanilla. [Parche del motor aislado](experiments/filament-entity-interaction.patch)

En Fabric 26.3 con Aria Backrooms 1.1.0 íntegro y en Pumpkin con el JAR de ensayo, un cliente Java 26.3 midió 1 × 0,5 bloques, 1,5 × 0,75 al cambiar `minecraft:scale` y 1 × 0,5 al restaurarla. El golpe a la caja redujo la salud del Dunk de 10 a 9 en ambos servidores. En Pumpkin se comprobó tras reiniciar con `PATH` vacío y SimpleJoinMessages desde la caché AOT. El cliente vio desaparecer la caja y las siete piezas al retirar al Dunk y siguió conectado tras enviar un golpe tardío al ID de la caja. Quedan por probar la selección con la mira, el clic derecho y la cámara en modo espectador. [Prueba con `--interaction`](../../benchmarks/filament_entity.py) · [Sonda de cliente](../../tests/fixtures/filament-entity-client/FilamentProbe.java)

#### Colisionador de entidades de Filament

El adaptador calcula el tamaño del colisionador con las dimensiones del mob. El cliente recibe un slime invisible, silencioso y sin gravedad a los pies de su dueño. El enganche añade su ID a los paquetes Java de pasajeros, después de los IDs de pasajeros reales. Pumpkin conserva un único mob en el mundo y el seguimiento retira las entidades proyectadas junto con él. Los cambios de tamaño y la escala mínima se envían a los clientes que siguen al mob en el momento del cambio, tal como se observó en BIL. [Parche del motor aislado](experiments/filament-entity-collision.patch)

En Fabric 26.3 con el JAR íntegro de Aria Backrooms y en Pumpkin con el JAR de ensayo, el cliente Java vio al Dunk llevar un slime de 0,52 × 0,52 bloques. Con el jugador en supervivencia y los pies en el suelo, la colisión lo desplazó de `z=8,8` a `9,16064`. Al reducir `minecraft:scale` del Dunk a 0,25, el colisionador midió 0,0325 × 0,0325 y el jugador acabó en `z=8,87740` desde la misma posición. La comprobación nativa se hizo tras reiniciar con SimpleJoinMessages desde caché AOT, `PATH` vacío y el servidor sin JVM. [Prueba con `--collision`](../../benchmarks/filament_entity.py)

Quedan las animaciones en juego, la selección de variantes y las entidades auxiliares de interacción y colisión.

#### Estados de los 88 bloques de Aria Backrooms

El registro usa los tipos de modelo de Polymer para enredaderas, hojas, cadenas, faroles, trampillas y sensores. Obtiene sus IDs del registro de Minecraft 26.3. Cuando una definición es virtual, comparte el estado vacío del tipo. Las enredaderas virtuales usan el último estado disponible de `twisting_vines` y los modelos visibles se asignan desde el principio de la lista.

Un JAR de ensayo conservó los 88 archivos de bloque originales, incluidos los barrotes con sus comandos de proximidad. Un cliente 26.3 sin Filament ni Polymer verificó 101 estados, con dos orientaciones en 13 de los bloques. Fabric y Pumpkin enviaron los mismos 101 IDs y propiedades al cliente, y el servidor conservó los IDs de los bloques al reabrir el mundo. Pumpkin reutilizó SimpleJoinMessages sin JVM. Quedan la distribución del paquete de recursos y el tratamiento de los estados vanilla reservados por ese paquete.

#### Ítems de bloque de Filament en el cliente

El host registra el ítem de cada bloque de Filament como ítem dinámico vinculado al bloque, con su tamaño de pila. El motor recibe cómo debe verlo el cliente y lo aplica al serializar cada pila. El cliente recibe `minecraft:paper` con los componentes que añade `PolymerItemUtils::createItemStack`: `item_model` con el ID del ítem, `use_cooldown` con ese ID como grupo, `enchantment_glint_override` desactivado, `item_name` traducible, `custom_data` con la pila original bajo `$polymer:stack` y `tooltip_display` con los encantamientos y modificadores de atributo ocultos. La comparación de las pilas con huella que envía el cliente al hacer clic usa la misma pila proyectada. Una pila proyectada que el cliente devuelve, como en modo creativo, se restaura al ítem registrado con la cantidad recibida. [Parche del host aislado](experiments/fabric-filament-items.patch)

Con el mismo JAR de 47 bloques originales se dieron `void_stone`, `level_0_light` y `level_5_window` en cantidades de 3, 1 y 64. Fabric 26.3 con Filament 1.8.12 y Polymer 0.18.7 y Pumpkin coincidieron en el ítem, la cantidad, el nombre y el parche de componentes de cada pila que listó el cliente, en el arranque inicial y al reabrir el mismo mundo. El recuento por ID en el servidor encontró las tres pilas antes y después de reiniciar. En los dos servidores el cliente de ensayo no listó la primera ranura de la barra rápida en algunas ejecuciones, aunque el servidor contaba sus tres unidades. Pumpkin ejecutó SimpleJoinMessages desde caché con `PATH` vacío y sin JVM.

Un cliente 26.3 devolvió una pila proyectada de `backrooms:level_0_light` al inventario creativo. Fabric y Pumpkin conservaron el ID original en la nueva ranura y al volver a cargar el mundo. Pumpkin restaura la pila en el manejador de inventario creativo después de verificar el modo de juego, también para el formato con longitud que usa 26.3.

Quedan la colocación desde el cliente, el texto adicional de `lore` y la presentación de componentes propios del ítem, como un tamaño de pila distinto de 64.

#### Ítems declarativos de Filament desde el JAR

El lector descubre las declaraciones `filament/item` por su ID y conserva sus componentes, recursos y comportamientos para el host. El adaptador registra los ítems que admiten el contrato de datos antes de cerrar el registro de Pumpkin. Genera el selector del cliente, recoge el modelo, sus ancestros y texturas del JAR e incorpora archivos de idioma por clave. El chequeo del JAR íntegro de Aria Backrooms 1.1.0 supera sus 35 declaraciones y se detiene en la tabla `minecraft:vault` de `colony_vault.json`. [Parche de proyección para el motor aislado](experiments/filament-declared-items.patch)

El ensayo nativo conserva las 30 declaraciones originales sin comportamientos ejecutables y genera sus 30 selectores. Un cliente Java 26.3 recibió `blue_almond_water` como papel con modelo renderizable, nombre traducible, dos líneas de descripción, nutrición 5, saturación 6 y consumo de bebida de 1,6 s. Al beber una de las dos unidades, el cliente conservó una y recibió 599 ticks observados de lentitud, igual que en la referencia con el JAR íntegro en Fabric 26.3. El inventario de Pumpkin conservó el ID original y una unidad tras reiniciar con `PATH` vacío, SimpleJoinMessages desde caché AOT y sin JVM en el servidor. [Prueba reproducible](../../benchmarks/filament_items.py)

El adaptador admite comida, consumo con aplicación o limpieza de efectos, descripción, enfriamiento y resto de consumo dentro de los formatos implementados. La prueba en cliente cubre el agua azul. Quedan la devolución de recipiente, los demás consumibles y cinco declaraciones que requieren `filament:item_interact_execute` o `filament:snowball`. El host informa del JAR, el ítem y el comportamiento cuando la declaración queda fuera del contrato.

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

### Patrones de armadura y recetas de herrería desde JARs Fabric

El lector descubre `trim_pattern/` por la ruta del recurso. Pumpkin publica el patrón con su descripción, ID de textura e indicador `decal` en el registro Java 26.3. Los patrones de los JAR conservan sus IDs de red durante la recarga de datapacks. El componente `minecraft:trim` usa el ID de red al intercambiar una pila con el cliente y el nombre del patrón al guardar. La mesa de herrería toma el patrón de la receta `smithing_trim`, que se valida con los registros de ítems y etiquetas activos. [Parche del host aislado](experiments/fabric-trim-patterns.patch)

Fabric usó Aria Backrooms 1.1.0 íntegro. Pumpkin usó un JAR de ensayo con `trim_pattern/smile.json`, `recipe/smile_trim.json`, la declaración de plantilla de Filament y sus recursos originales. Un cliente Java 26.3 puso en la mesa la plantilla, una pechera de diamante y un lingote de oro. La salida y el inventario mostraron el patrón `backrooms:smile` con material `minecraft:gold`. Los clientes de ambos servidores recibieron el mismo identificador de textura, descripción y valor de `decal`. El ZIP generado por Pumpkin incluyó las dos texturas de armadura y sus metadatos de animación originales. [JAR y hash](../../worldgen-artifacts.lock)

Al reabrir el mundo, el cliente recuperó la pechera y un casco con el patrón vanilla `minecraft:rib` y cuarzo. Una acción creativa volvió a enviar la pechera al servidor. Pumpkin guardó `backrooms:smile` y `minecraft:gold` en la ranura de destino. El servidor reutilizó SimpleJoinMessages desde caché con `PATH` vacío y sin JVM. La prueba de registro también añade un datapack cuyo nombre ordenaría antes de un patrón de JAR y verifica que el ID de este último se conserva.

El JAR íntegro supera ahora `data/backrooms/trim_pattern/smile.json`. El siguiente diagnóstico es `attributes.minecraft:audio/ambient_sounds` en `data/backrooms/worldgen/biome/agoraphobia.json`. Quedan fuera de este ensayo los materiales de armadura personalizados y la comparación visual del patrón renderizado.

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

### Etiquetas de estructuras desde JARs Fabric

El host lee `data/<namespace>/tags/worldgen/structure/` y publica las etiquetas al terminar de registrar las estructuras jigsaw. El resolutor compartido comprueba los miembros obligatorios, sigue referencias entre JAR y propaga las ampliaciones a las etiquetas vanilla que las referencian. `/locate structure` y las consultas de ubicación que leen el registro usan esos miembros. Los nombres de etiquetas nuevas se ofrecen en el autocompletado de `/locate`. [Parche del host aislado](experiments/fabric-structure-tags.patch)

Fabric 26.3 usó Thun’s Structures 1.3.4 íntegro. Para aislar las búsquedas, Pumpkin usó una copia con los recursos de estructuras intactos y las tablas de botín retiradas. Un JAR de prueba añadió `#example:thuns` con el molino, el castillo y una estructura opcional ausente. Un segundo JAR añadió `#example:nested/lookup` con una referencia al primero. Los dos JAR añadieron el molino a `#minecraft:village` y `#minecraft:shipwreck`, respectivamente. [Artefacto fijado](../../worldgen-artifacts.lock)

Con semilla `881`, ambos servidores localizaron el molino en `(-2144, 480)` desde el origen con las dos etiquetas de prueba. Desde el mismo origen, `#minecraft:village` localizó la aldea de taiga en `(896, -528)`. Desde el molino, `#minecraft:village` y `#minecraft:dolphin_located` localizaron el propio molino. La última etiqueta lo incluyó a través de `#minecraft:shipwreck`. Las cinco búsquedas se repitieron tras reiniciar. Pumpkin reutilizó SimpleJoinMessages desde la caché AOT con `PATH` vacío y sin JVM.

`check-content-aot` superó las trece etiquetas de estructuras del JAR íntegro de Aria Backrooms 1.1.0 y se detuvo en `data/backrooms/trim_pattern/smile.json`. Quedan el reemplazo mediante `replace: true`, la búsqueda de estas etiquetas dentro de las dimensiones de Aria y las tablas de botín que bloquean el arranque de Thun’s Structures íntegro en esta rama.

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

## Inicializadores de la plantilla MultiLoader

Fabric Loader no ejecuta en un servidor dedicado los puntos de entrada `client`, `modmenu` ni `fabric-datagen`: ModMenu es un mod de cliente y los generadores de datos solo se ejecutan con `runDatagen`. Los contratos de inicialización vacía y de registro de comandos los ignoran. Cualquier otro punto de entrada desconocido se sigue rechazando.

El contrato de inicialización vacía acepta ahora un inicializador estático cuando sus efectos no son observables. Solo puede guardar en campos estáticos de su propia clase constantes, un logger de `LogUtils` o `LoggerFactory`, campos de otras clases cuyo inicializador cumple la misma regla y el proveedor que devuelve el método `Services.load` de la plantilla MultiLoader. Ese método debe coincidir instrucción por instrucción con la plantilla: el primer proveedor de `ServiceLoader`, una excepción si no hay ninguno y una línea de registro de nivel `debug`. El archivo `META-INF/services` debe nombrar un único proveedor público con constructor vacío. Los archivos de servicio cuya interfaz está en el mismo JAR ya no cuentan como código Java fuera del contrato de generación, porque solo los carga el código del JAR que se acaba de verificar.

Con el mismo corpus local de 79 proyectos que ya estaba descargado, los nueve que pasaban siguen pasando y once avanzan una o dos etapas. Amplified Dimension, Desert Dimension y Superflat Dimension 0.0.2 superan su inicializador y se detienen en los datos de WorldPortal y DimensionFixer. Una prueba con el JAR publicado de Desert Dimension acepta la plantilla y rechaza una copia del JAR que declara un segundo proveedor.

## Portales de WorldPortal con Desert Dimension

WorldPortal 0.0.13 decide con Mixins adónde lleva un portal del Nether según los cuatro bloques de las esquinas del marco de obsidiana. Desert Dimension 0.0.2 declara uno con arenisca arriba y roca abajo que lleva a `desertdimension:overworld`. En Fabric 26.3 el registro avisa de que falta `UnifiedMixinConfigPlugin` con la versión de OrenoCommons que elige el Loader, pero los Mixins se aplican igualmente: un cerdo que entra en ese portal del Overworld aparece en el desierto.

Pumpkin no ejecuta el JAR de WorldPortal. El host lo reconoce por su SHA-256 fijado y reproduce su comportamiento de forma nativa con el parche [`fabric-world-portal-hooks`](experiments/fabric-world-portal-hooks.patch):

- Una extensión de portales elige el destino cuando empieza el viaje. Si las esquinas coinciden con una configuración de `worldportal/portal/`, el destino es el suyo. Si el portal está en el destino de esa configuración y tiene un enlace de vuelta, el destino es la dimensión de origen. Un portal sin configuración solo funciona en el Overworld y el Nether, como en la referencia.
- El fuego enciende portales en cualquier dimensión mientras exista una configuración vertical, como `BaseFireBlockLMixin`.
- En el destino solo se reutiliza un portal con las mismas cuatro esquinas. Un portal nuevo recibe esas esquinas. Un viaje vanilla no reutiliza un portal que coincida con una configuración.
- `worldportal:portals` se guarda en `data/worldportal/portals.dat` de cada dimensión con el mismo formato NBT. `config/worldportal-common.toml` se escribe con los mismos bytes que en Fabric.

El ensayo también encontró tres diferencias de Pumpkin con vanilla, que el mismo parche corrige:

- Las entidades que no son jugadores no cambiaban de dimensión: el teletransporte movía la posición dentro del mundo de origen. Ahora se crea una copia con los mismos datos y UUID en el mundo de destino y se descarta la original, como `Entity.teleportCrossDimension`.
- La búsqueda de sitio para un portal nuevo recorría un cuadrado de 65×65 en los dos ejes. Ahora sigue `PortalForcer.createPortal`: la espiral `BlockPos.spiralAround` de radio 16, el eje del portal de entrada, la regla de profundidad del hueco y la primera posición a la menor distancia.
- Falta el ticket `portal` de 300 ticks y radio 3 que vanilla coloca en la salida. Sin él los chunks de la salida se descargaban en cuanto llegaba la entidad.

En una instancia con Desert Dimension, WorldPortal y DimensionFixer publicados, Fabric y Pumpkin coincidieron en 43 de las 45 respuestas del ensayo, en frío y al reabrir con el módulo AOT reutilizado. El portal se encendió, el cerdo llegó al desierto, la salida se construyó en las mismas coordenadas (de 2,64,0 a 3,66,0, eje X) con las mismas esquinas, y un segundo cerdo volvió al Overworld por ella. Las dos respuestas restantes son mensajes de la espera de `forceload` y de `save-all`. Los cuatro archivos `portals.dat` coincidieron en contenido, y `worldportal-common.toml` byte a byte.

### Amplified Dimension, Superflat Dimension y DimensionFixer

Amplified Dimension 0.0.2 y Superflat Dimension 0.0.2 usan la misma plantilla con otras esquinas. Con WorldPortal y DimensionFixer publicados, Fabric y Pumpkin coincidieron en 27 de 29 y 39 de 41 respuestas, y en todos los archivos `portals.dat`. En los dos casos un cerdo viajó a la dimensión, la salida se construyó en las mismas coordenadas y un segundo cerdo volvió al Overworld. Las diferencias son las mismas dos líneas de registro.

El parche [`fabric-dimension-fixer`](experiments/fabric-dimension-fixer.patch) aplica los alias de DimensionFixer a los predicados `location_check` y a las condiciones de ubicación de los avances. Con la configuración por defecto, cualquier mundo de tipo `minecraft:overworld` u `overworld_caves` cuenta como el Overworld, y lo mismo para el Nether y el End. Los alias de `dimensionfixer/alias/` de los JAR se unen a esos. En Superflat Dimension, cuyo JAR añade su tipo propio al alias del Overworld, un predicado de dimensión `minecraft:overworld` se cumplió en `superflatdimension:overworld` y uno del Nether no, igual que en Fabric. `config/dimensionfixer-common.toml` se escribe con los mismos bytes.

Superflat Dimension sacó a la luz otras tres diferencias de Pumpkin con vanilla en la búsqueda de sitio para un portal:

- La altura mínima de un mundo con generador plano venía de los ajustes de ruido y valía 0. Vanilla toma `Level.getMinY` del tipo de dimensión.
- `getHeight` devuelve el primer bloque libre sobre el último que bloquea el movimiento, uno más que el mapa de alturas de Pumpkin.
- Vanilla lee el fondo del mundo como altura de una columna cuyo chunk no está cargado, y la búsqueda carga los chunks al leer sus bloques. Así la primera columna de cada chunk nuevo nunca alberga el portal. Pumpkin cargaba antes los chunks de alrededor. Ahora la búsqueda anota qué chunks estaban cargados y cuáles va leyendo. Un viaje vanilla del Overworld a un Nether plano construyó la salida en las mismas coordenadas que Fabric, y antes quedaba un bloque al oeste.

### Portales horizontales de WorldPortal

Los tres JAR declaran también una configuración `worldportal:horizontal`: un anillo de obsidiana en el suelo con las mismas esquinas, que el fuego llena de bloques de portal del End. El parche [`fabric-world-portal-horizontal`](experiments/fabric-world-portal-horizontal.patch) añade a la extensión de portales el encendido del anillo, el viaje desde un portal del End rodeado de obsidiana como si fuera del Nether, su rotura cuando el anillo se abre y la búsqueda de salidas horizontales ya registradas. Esta última reproduce el error de WorldPortal que usa coordenadas de bloque como coordenadas de chunk, así que solo encuentra portales cerca del origen. Un portal del End de una fortaleza sigue el camino vanilla.

En una instancia con Desert Dimension, Fabric y Pumpkin coincidieron en 29 de 31 respuestas. El anillo de 2×3 se encendió, el cerdo llegó al desierto sobre una salida horizontal en las mismas coordenadas (de 2,64,0 a 3,64,2) con las mismas esquinas, y un segundo cerdo volvió al Overworld por el portal de partida. Los archivos `portals.dat` coincidieron.

El ensayo encontró dos diferencias más con vanilla, corregidas en Pumpkin:

- `LivingEntity.getRelativePortalPosition` anula la profundidad de la posición relativa, así que una entidad viva sale siempre por el centro del portal. Pumpkin la conservaba. Con entradas en z=1,5, 2,0 y 2,8, Fabric dejó el cerdo en z=0,5, y Pumpkin ahora también.
- `/data get` mostraba los `float` y `double` con el formato de Rust (`64d`). El parche [`vanilla-snbt-number-format`](experiments/vanilla-snbt-number-format.patch) usa el de `String.valueOf` de Java (`64.0d`, `1.0E7`), que es el que muestra vanilla.

### Mushroom Fields Dimension

Mushroom Fields Dimension 0.0.2 usa la misma plantilla con micelio arriba y tierra gruesa abajo, y genera el bioma vanilla `mushroom_fields` con una fuente fija. La primera comparación construyó la salida en otro sitio. Pumpkin había colocado una seta gigante marrón en Y=72 donde Fabric no tenía ninguna. Vanilla numera las features en el orden que forman los biomas de la propia fuente, y de ese número salen las semillas de decoración. Pumpkin usaba el orden global de vanilla para un bioma vanilla fijo. El parche [`vanilla-fixed-biome-feature-order`](experiments/vanilla-fixed-biome-feature-order.patch) calcula el orden propio para las fuentes fijas y explícitas. Después, Fabric y Pumpkin coincidieron en 27 de 29 respuestas y en todos los archivos `portals.dat`, con la salida en las mismas coordenadas (de -4,69,-12 a -3,71,-12). Desert, Amplified y Superflat Dimension siguieron coincidiendo.

### Modified Biome Source con Badlands y Forest Biomes Dimension

Badlands Biomes Dimension y Forest Biomes Dimension 0.0.2 dependen de Modified Biome Source 0.0.4, descargado de Modrinth con su SHA-512 y fijado en [`worldgen-artifacts.lock`](../../worldgen-artifacts.lock). Su fuente `modifiedbiomesource:minecraft_multi_noise` toma la lista del preset del Overworld, conserva las entradas cuyo bioma pertenece a `allows` y no a `denies`, y añade el bioma `fallback` en el punto central del clima. El host reescribe esa fuente como la lista explícita `minecraft:multi_noise` que construye el mod. La lista del preset, con 7.594 entradas en su orden, se obtuvo de `OverworldBiomeBuilder.addBiomes` del servidor 26.3.

Fabric y Pumpkin coincidieron en el viaje de ida y vuelta, en los archivos `portals.dat` y en el bioma de nueve puntos separados 800 bloques en cada dimensión. En Badlands aparecieron `badlands`, `wooded_badlands` y `eroded_badlands`, y en Forest `forest` y `birch_forest`. Las demás diferencias de las respuestas son mensajes de `forceload`, que Pumpkin escribe más tarde. Faltan el soporte de biomas de otros mods (`mod_support`) y el preset del Nether.

### The Void Dimension

The Void Dimension 0.0.1 genera un mundo plano con una capa de aire, el bioma `the_void` y `features` activado. Pumpkin no decoraba los mundos planos con las features de su bioma. El parche [`vanilla-flat-biome-features`](experiments/vanilla-flat-biome-features.patch) usa en ese caso la misma decoración que los demás generadores, con el orden de features del propio bioma. En `the_void` eso coloca `void_start_platform`. En los 49 puntos comparados, Fabric y Pumpkin colocaron la misma plataforma de piedra en Y=-61, de -8 a 24 en X y Z, con adoquín en el centro. El viaje de ida y vuelta coincidió en 617 de 619 respuestas y en los archivos `portals.dat`. La salida en el vacío usa la plataforma de reserva de vanilla. Los lagos de los mundos planos siguen fuera del contrato.

Faltan estas partes de DimensionFixer: los activadores de avance adicionales, el radio de búsqueda, `is_flat`, las pasarelas del End y los mapas. Cuando varias configuraciones de WorldPortal coinciden, Pumpkin elige la primera por ID y Fabric una al azar con un orden que cambia en cada ejecución.

## Higher Heights con mundos de 4064 bloques

Higher Heights Ultimate 4064 para 26.3 es un datapack dentro de un JAR de Fabric. Sustituye los tipos de dimensión vanilla `overworld`, `overworld_caves`, `the_end` y `the_nether`: el Overworld y el End van de Y=-2032 a 2031 (`min_y` -2032, `height` 4064) y el Nether de 0 a 2031. `logical_height` no cambia. Son los límites máximos que acepta `DimensionType` en vanilla: altura hasta 4064, `min_y` desde -2032, `min_y + height` hasta 2032 y todo múltiplo de 16.

El contrato de datos acepta ahora `min_y` y `height` dentro de esos límites, y `overworld_caves` como entrada de dimensión. El host aplica `min_y` al tipo vanilla y compara los números por valor, así que `ambient_light` entero o decimal da el mismo tipo. Pumpkin guardaba el fondo del mundo en `i8`, que no llega a la sección -127. El parche [`vanilla-tall-world-bottom`](experiments/vanilla-tall-world-bottom.patch) lo pasa a `i16` en la generación, los tallados, la búsqueda de biomas y la caché de generación, y corrige el desbordamiento del índice Y de sección al guardar un chunk.

Con LEVEL_TYPE `minecraft:normal`, Fabric y Pumpkin coincidieron en 227 de 228 respuestas: bloques colocados en Y=2030 y -2031, el rechazo de Y=2032 y -2033, y la roca madre y la piedra cerca del fondo. La única diferencia es el mensaje de la espera de `forceload`. La plantilla de Fabric del ensayo usa un mundo plano, y sin ese ajuste la comparación no es válida.

## Better Trees y los árboles de 26.3

Better Trees 2.0.0 es un datapack en un JAR de Fabric que sustituye 45 árboles vanilla por versiones propias. Usa tipos de 26.3 que el contrato no aceptaba y que se comprobaron en el bytecode del servidor 26.3:

- La feature `sequence` coloca cada feature en el mismo origen y se detiene en la primera que falla. `overlay` ya existía en el motor y ahora también en el contrato. Las dos aceptan una sola entrada o una lista, como `HolderSet`.
- El predicado `volume_match` exige que su predicado se cumpla en cada posición de la caja de `min` a `max`, en orden x, z, y.
- El proveedor `random_block` toma el estado por defecto de un bloque elegido con `nextInt` sobre la lista.
- Los modificadores `random_chance`, que conserva la posición si `nextFloat()` es menor que la probabilidad, y `randomly_selected`, que aplica un modificador elegido con `nextInt`.
- Los troncos `fancy`, `dark_oak` y `poplar`, los follajes `dark_oak`, `mega_pine`, `cherry` y `poplar`, y los decoradores `leave_vine`, `cocoa`, `beehive`, `creaking_heart`, `alter_ground`, `attached_to_logs` y `place_on_ground`. El motor ya los tenía para los árboles vanilla.
- Una cadena en un campo de proveedor es una referencia al registro `worldgen/block_state_provider`. El contrato incluye los 8 proveedores vanilla, como `podzol_beneath_tree` y `mangrove_propagule`, y rechaza los demás nombres.

El parche [`vanilla-tree-features`](experiments/vanilla-tree-features.patch) añade esos tipos al motor y corrige cuatro diferencias con vanilla que también afectan a los árboles vanilla:

- El proveedor del tronco se evaluaba una vez por árbol. Vanilla lo evalúa en cada tronco, como `TrunkPlacer.placeLog`. Con un proveedor `rule_based`, que Better Trees usa en las ramas de la pícea gigante, el resultado cambia.
- El follaje con un proveedor `rule_based` sin regla aplicable ponía aire. Vanilla deja el bloque que había.
- El decorador `pale_moss` ignoraba `ground_probability`, que vale 0,8 en el roble pálido vanilla. Ahora baraja los troncos con `Util.shuffledCopy`, toma el más bajo y coloca `pale_moss_patch` encima.
- Las hojas del borde de un árbol no programaban el tick de `LeavesBlock.updateShape`, y los chunks en generación no guardaban ticks de bloque. En el control vanilla, 581 de 2.694 hojas tenían una distancia mayor que la que dan sus vecinas. Con el parche no queda ninguna, igual que en Fabric.

La comparación con Fabric lee los bloques de árbol de 3×3 chunks forzados del Overworld con la semilla 20261119. Dos ejecuciones de Fabric dieron el mismo chunk central. Dos de Pumpkin no, porque Pumpkin decora los chunks en paralelo y el orden decide qué árbol bloquea a otro en un bosque denso. Por eso la comparación es estadística. Con Better Trees, el chunk central coincidió bloque a bloque en 1.093 de 1.413 posiciones, más que el control vanilla. En los 9 chunks, Fabric generó 7.917 hojas de roble, 748 troncos de roble y 125 de abedul, y Pumpkin 8.880, 796 y 148. Sin el mod, los dos generan unas 2.500 hojas de roble. Las proporciones de hojas y troncos de Better Trees aparecen en los dos servidores. Fabric genera menos hojarasca que Pumpkin, 334 frente a 436.

Quedan fuera los proveedores de estados con nombre propio de un mod y el proveedor vanilla `noise_threshold`, que solo usa `flower_plain`. El orden de decoración de vanilla no se reproduce.

## Simple Vanilla Commands y las respuestas de `/item` y `/function`

Simple Vanilla Commands 1.1 es un datapack en un JAR de Fabric con `/trigger sit`, `lay` y `hat`. Usa el modificador de ítem `set_count`, `item replace … from entity … <modificador>`, el campo `input` del predicado de jugador para detectar si se agacha y un `fabric.mod.json` con saltos de línea literales dentro de una cadena. Todo se comprobó en el servidor 26.3:

- `set_count` suma o fija la cantidad, y después `ItemCommands` limita la pila a su tamaño máximo. Una cantidad de 0 vacía el espacio. El contrato acepta una cantidad constante.
- `item replace … from entity` admite el modificador opcional que vanilla aplica a la copia de cada ítem.
- `input` compara `forward`, `backward`, `left`, `right`, `jump`, `sneak` y `sprint` con el último paquete de entrada del cliente.
- El lector de JSON de Fabric Loader, una copia de `JsonReader` de Gson, acepta caracteres de control dentro de las cadenas. El inventario los escapa antes de leer el descriptor.

El parche [`vanilla-item-command-feedback`](experiments/vanilla-item-command-feedback.patch) añade esas piezas al motor y corrige cuatro diferencias de respuesta con vanilla:

- `/item` responde como `CommandResponseTracker`. `modify` cuenta los espacios no vacíos en los que se pudo escribir, aunque el modificador no cambie nada. Un espacio de armadura que no acepta el ítem da "No targets accepted items into specified slots". Un espacio vacío da "The target does not have slot" con el nombre que se escribió.
- `/function` escribe "Running function" antes de ejecutar y ejecuta el cuerpo sin mensajes, como `withSuppressedOutput`. Lo mismo vale para las funciones de tick, las programadas y las recompensas de avances. Si la función devuelve un valor, escribe "Function … returned …".
- Una pila sin componentes se guarda sin `components: {}`, como `ItemStack.CODEC`.
- `data get` escribe las claves de un compuesto en el orden de un `HashMap` de Java: por el cubo de `String.hashCode` en una tabla que crece desde 16.

Con un soporte de armadura que lleva 5 bloques de piedra en la mano, Fabric y Pumpkin dieron las mismas respuestas a `function commands:commands/hat/equip`, a las variantes de `item modify` y `item replace` y a los errores. La pila bajó de 5 a 0 igual en los dos. Las respuestas de `data get … equipment` aún difieren en el orden de `mainhand` y `head`. Las dos claves caen en el mismo cubo y vanilla las ordena por inserción, un orden que el compuesto de Pumpkin no guarda. Quedan fuera los proveedores de número no constantes en `set_count`, la sintaxis completa de `/item` de 26.3 (`fill`, `override` y las fuentes de espacios) y el tope de permiso de nivel 2 dentro de las funciones.

## Nether Gold Ore Drops Raw Gold y las carpetas de 1.21

Nether Gold Ore Drops Raw Gold 1.4 es un datapack en un JAR de Fabric que cambia la tabla de botín del mineral de oro del Nether para que suelte oro en bruto. Guarda los recursos de las versiones anteriores a 1.21 en carpetas en plural (`advancements`, `loot_tables`) y los de 26.3 en superposiciones. Minecraft 26.3 usa el formato de datos 121 y aplica `overlay_48`, `overlay_71` y `overlay_121`.

- Desde 1.21 el servidor solo lee las carpetas en singular. El inventario ignora ahora también `advancements`, `loot_tables`, `recipes`, `predicates`, `item_modifiers`, `structures` y las etiquetas en plural, igual que hacía con `functions`.
- El icono de un avance es un `ItemStackTemplate`: acepta `count` y `components`. El avance de la superposición usa una cabeza de jugador con `minecraft:profile`. El host decodifica el icono con los componentes del motor y rechaza los que no puede leer.

El parche [`vanilla-item-entity-name`](experiments/vanilla-item-entity-name.patch) corrige el nombre de una entidad de ítem. Pumpkin escribía "Item", y vanilla usa el nombre del ítem, como `ItemEntity.getName`. `Entity.getDisplayName` parte ahora de ese nombre, como en vanilla.

Con `loot spawn … mine` sobre el mineral, Fabric y Pumpkin coincidieron en 13 de 14 respuestas. Un pico de hierro y uno de madera soltaron un oro en bruto, uno con toque de seda soltó el mineral, y romper el bloque dejó un ítem. La respuesta restante es el mensaje de la espera de `forceload`.

## Epic Witch Huts y las apariciones dentro de estructuras

Epic Witch Huts 1.3.2 añade una cabaña de bruja jigsaw con `spawn_overrides` y un conjunto de estructuras con `locate_offset`. Pumpkin no tenía ninguna de las dos cosas, tampoco para las estructuras vanilla.

El parche [`vanilla-structure-spawn-overrides`](experiments/vanilla-structure-spawn-overrides.patch) sigue `ChunkGenerator.getMobsAt` y `NaturalSpawner.mobsAt`:

- Al terminar un chunk se guardan en `PumpkinCustomData` la caja completa y las cajas de las piezas de cada estructura con `spawn_overrides` que empieza en el chunk o lo alcanza. Así sobreviven a un reinicio.
- La aparición natural usa la lista de la primera estructura cuya anulación para la categoría cubre la posición: por pieza (`piece`) o por caja completa (`full`). Si no hay ninguna, usa la del bioma. Con una lista vacía no aparece nada.
- Un monstruo sobre ladrillos del Nether dentro de la caja de una fortaleza usa la lista de la fortaleza, como `isInNetherFortressBounds`.
- `/locate` informa de la esquina del chunk más `locate_offset`, como `getLocatePos`. El tesoro enterrado vanilla usa [9, 0, 9].

El contrato acepta `spawn_overrides` con las ocho categorías vanilla, el tipo de entidad, `count` de 1 a 255 y el peso, y `locate_offset` dentro de -16..=16. Con el mod, `/locate` dio en Fabric y en Pumpkin la cabaña en [-2925, ~, -237], el tesoro enterrado en [1113, ~, -695], la cabaña vanilla en [-2928, ~, -240] y el puesto de saqueadores en [576, ~, 816]. La aparición natural necesita un jugador cerca, así que esa parte se comprobó con una prueba unitaria sobre los datos vanilla de la cabaña y la fortaleza. Falta comprobarla en partida con un cliente. Los chunks guardados antes de este parche no tienen las cajas.

## Trek y la sustitución de estructuras vanilla

Trek B0.6.2.1 es un datapack de estructuras empaquetado como mod Fabric. Además de sus 139 estructuras jigsaw, sustituye el puesto de saqueadores vanilla, añade cuatro puestos y una fortaleza nueva en el espacio `minecraft:`, cambia los conjuntos de aldeas, puestos, ciudades del End y fortalezas, y reemplaza plantillas de la ciudad del End, la mansión y el puesto.

Los parches para llegar hasta aquí:

- [`vanilla-fossil-processors`](experiments/vanilla-fossil-processors.patch): `FossilFeature` con listas de procesadores, como vanilla, y anclas `above_bottom`/`below_top` en el rango -2032..2031.
- [`vanilla-pool-feature-lists`](experiments/vanilla-pool-feature-lists.patch): las features dentro de `list_pool_element` se colocan, como `ListPoolElement`.
- [`vanilla-structure-overrides`](experiments/vanilla-structure-overrides.patch):
  - Una definición del datapack sustituye a una estructura vanilla: `Structure::get`, los biomas y el límite vertical leen primero la sustitución. Las estructuras nuevas en `minecraft:` se encuentran también por su nombre corto.
  - El conjunto de fortalezas en anillos puede cambiar de estructuras si conserva la colocación vanilla. Las posiciones de los anillos se calculan una vez con esa colocación.
  - `/locate` resuelve el inicio real en cada chunk de un anillo con varias estructuras.
  - `/locate` sigue el orden de `ChunkGenerator.getNearestGeneratedStructure`: en cada anillo de regiones se queda con el primer acierto de cada colocación, en orden x y luego z, y no con el más cercano. Busca todas las colocaciones dispersas juntas.
  - Los fósiles colocan las entidades de bloque de su plantilla. Los contenedores aleatorizables vanilla toman antes su `LootTableSeed` del aleatorio de la feature.
- [`vanilla-loot-level-enchant`](experiments/vanilla-loot-level-enchant.patch): `set_damage`, `set_instrument` y `enchant_with_levels`. La última sigue `EnchantmentHelper.selectEnchantment` (coste con encantabilidad, desviación de ±15 %, selección ponderada y filtrado por compatibilidad) sobre el aleatorio del botín.

El host deja los `feature_pool_element` en línea como placed features con nombre privado. También rechaza sustituir estructuras vanilla que no son jigsaw y resuelve los estados parciales con `matches_property`: `south=none` de un muro no es la propiedad de la redstone.

Con Trek y Fabric API, la misma semilla y `execute positioned` fijos, los 13 `/locate` coinciden con Fabric:

- Cuatro estructuras de Trek y su aldea de llanura.
- El puesto sustituido y el nuevo `minecraft:pillager_outpost_forest`.
- `minecraft:stronghold` y `minecraft:stronghold_big`, que comparten anillos.
- Aldeas de llanura, sabana y nevada, la etiqueta `#minecraft:village` y la aldea de pantano de Trek.

Sin `positioned`, la consola de cada servidor busca desde su propio punto de aparición, que no coincide.

Límites:

- Falta comparar bloques generados y botín en partida.
- Las cajas de shulker de color no reciben semilla de botín.
- La tabla de botín vanilla generada sigue sin estas tres funciones de botín.

## Instancias de mods para Minecraft 1.21.1

Una instancia es de la versión de Minecraft para la que están hechos sus mods, como un servidor de mods Java. El lanzador la elige al arrancar. Primero se queda con las versiones que admiten los rangos `depends.minecraft` de todos los mods. Entre ellas elige la que más mods declaran como versión de compilación en el manifiesto (`Fabric-Minecraft-Version`, que escribe Loom). Si empatan, elige la más nueva. Sin mods, o con mods de 26.3, la instancia es 26.3. Las versiones posibles van de 1.20.5 a 26.3. Si los mods piden versiones incompatibles, el lanzador lo dice y no arranca. Por ejemplo, un mod de 1.21.1 junto a XP Tome de 26.3 da «ninguna versión de Minecraft admitida (…) cumple lo que piden los mods».

Si la versión no es 26.3, el host solo admite los clientes de esa versión. Para ellos traduce los paquetes con [pumpkin-java-multiversion](https://github.com/Pumpkin-MC/pumpkin-java-multiversion), el traductor de upstream, enlazado en nativo: el host escucha los eventos de paquetes del núcleo y no carga el plugin WASM. Ese plugin no compila contra la API de plugins actual, porque necesita ganchos que upstream quitó de la WIT v0.1. `tools/build-content-host.sh` lo descarga en el commit `949075e5` y le aplica `pumpkin-java-multiversion-native.patch`, que separa en la feature `wasm` la parte que depende de la API WASM. Su `build.rs` lee los JAR de servidor de Mojang de cada versión y ejecuta sus generadores de datos con Java 17 o posterior. Un cliente 26.3 que entra en una instancia 1.21.1 recibe «Este servidor es Minecraft 1.21.1: sus mods son para esa versión». Una instancia 26.3 no registra ningún traductor, así que sus clientes no pagan un evento por paquete.

Prueba con clientes reales vanilla 1.21.1 y 26.3 de portablemc en Xvfb, el host de debug y el lanzador `iter` (03-12-2026):

| Instancia | Cliente 1.21.1 | Cliente 26.3 |
| --- | --- | --- |
| Mod de datos para 1.21.1 (`~1.21.1`, compilado para 1.21.1) | Entra. Recibe el chat, ve el bloque que coloca `setblock` y la salida de la función del mod. | Rechazado: «Este servidor es Minecraft 1.21.1». |
| Sin mods (26.3) | Rechazado: `multiplayer.disconnect.outdated_client` (26.3). | Entra. Recibe el chat y ve el bloque. |
| XP Tome, Fabric API y Forge Config API Port (26.3, con contenido) | Rechazado: `outdated_client`. | Rechazado: «Fabric API registry sync is required». |
| Mod de 1.21.1 junto a mods de 26.3 | El lanzador no arranca la instancia. | El lanzador no arranca la instancia. |

Un cliente sin los mods entra en una instancia cuyos mods solo actúan en el servidor, como en Fabric. Si los mods registran contenido, el servidor exige la sincronización de registros de Fabric. Los mods con código de 1.21.1 aún no compilan: usan nombres *intermediary* y la API de 1.21.1. Con el modpack de Cobblemon 1.8.4 ningún JAR pasa el evaluador (0 de 34). El 87 % de las clases y de los métodos de Minecraft que usan existe igual en 26.3. Lo que falta es la siguiente etapa: traducir los nombres, la API y la sincronización de registros de Fabric para clientes 1.21.1.

### Nombres de Minecraft 1.21.1 y plugins en una instancia 1.21.1

Loom compila los JAR Fabric de 1.21.1 con los nombres *intermediary* de Minecraft (`net/minecraft/class_1799`, `method_7971`). El manifiesto lo declara con `Fabric-Mapping-Namespace: intermediary`. El lanzador traduce cada uno de esos JAR una sola vez a los nombres de Mojang de 1.21.1, que 26.3 conserva casi siempre, y deja la copia en `.aot-cache/remapped/`. Desde ahí lo leen el evaluador, el compilador y el host. Los mapeos son el intermediary de Fabric y el mapeo de cliente de Mojang de 1.21.1. El lanzador los descarga la primera vez y comprueba su SHA-256 (`mappings-artifacts.lock`). Los nombres intermediary son únicos, así que la traducción sustituye cada nombre en las cadenas de las clases, las configuraciones de mixins, los refmaps y los access wideners. En los 34 JAR de servidor del modpack de Cobblemon 1.8.4 quedan sin traducir 3 cadenas, que no son de Minecraft.

El evaluador sigue ahora a Fabric Loader en un servidor dedicado:
- Un mod `environment: client` queda inactivo (`WRONG_ENVIRONMENT`) en vez de dar error.
- Se ejecutan los entrypoints `main` y luego `server`.
- Se ignoran los plugins de mods de cliente: JEI, EMI, REI, mezz_config, AppleSkin y dynamic lights.
- Un Fabric API de otra versión lo proporciona el host. El de 1.21.1 también responde al id antiguo `fabric`.

Con esto, de los 34 JAR pasan el evaluador mezz_config, prickle y EMI. Quedan inactivos enchdesc y tipsmod, que son solo de cliente, y Fabric API 1.21.1. El resto se para en mixins sin gancho en el host (17 JAR, entre ellos Lithium, FerriteCore y Krypton, que optimizan el servidor Java), en JAR anidados (Cobblemon, Balm, YACL, JEI, Konkrete, Melody) o en librerías sin entrypoint (cloth-config, placeholder-api, Advanced Core Info).

Los plugins Bukkit compilados enteros funcionan igual en una instancia de un mod para 1.21.1. `benchmarks/bukkit_plugins.py` admite ahora `VANILLA=<versión>`: un cliente vanilla de esa versión escribe los comandos en su chat por XTEST y el resultado es el texto del chat. `TEXT=1` compara solo el texto con la referencia de Paper 26.3 build 205. Resultados del 03-12-2026, con un cliente vanilla 1.21.1:

| Escenario | Iguales a Paper |
| --- | --- |
| BetterWarps 3.1 | 11/12 |
| SimpleWarps 1.1 | 15/16 |
| simplespawn 1.3 y JoinMessage 1.0 | 9/10 |
| TPSpawn 1.3.0 (Paper) | 13/13 |
| Missing Colors 3.1.1 y PuddingAPI | 5/5 |

Las tres diferencias son la misma: el servidor envía la clave traducible `command.unknown.command`, y el cliente 1.21.1 la escribe «Unknown or incomplete command, see below for error», mientras que el cliente 26.3 de la referencia escribe «Unknown or incomplete command. See below for error».

### Mods en Kotlin

Un mod escrito en Kotlin llega como bytecode JVM normal, así que el compilador general lo compila como cualquier JAR. Cobblemon 1.8.4 tiene 11 706 métodos y compila entero. Lo propio de Kotlin es su runtime (`kotlin-stdlib`, `kotlin-reflect`, corrutinas, `kotlinx-*`), que el mod trae anidado en `fabric-language-kotlin`. Ese runtime se trata como una biblioteca más del grupo: se compila solo lo que el mod alcanza.

- **Adaptador.** Un punto de entrada `{"adapter": "kotlin", "value": "a.B"}` se sirve en nativo, como lo hace el `KotlinAdapter` de fabric-language-kotlin. Un `object` de Kotlin se toma por su campo estático `INSTANCE` (`entry_runners`); una clase, por su constructor. Se rechazan los otros adaptadores y las entradas `Clase::miembro`.
- **Comprobaciones de nulos.** `Intrinsics.checkNotNull*` y `areEqual`, que el compilador de Kotlin emite en cada función, se generan en línea como `Objects.requireNonNull` y `Objects.equals`. En Cobblemon son la clase más llamada: 5 600 llamadas. Una comprobación que falla lanza `NullPointerException` sin el texto de Kotlin.
- **Medida contra la JVM.** `kotlin-stdlib` 2.2.20 se compila sola (1 335 métodos estáticos) y se compara con la JVM como Minecraft (`aot-general-run` y `Oracle.java`). Coinciden 901 de 1 018 métodos medidos (88,5 %). Las 117 diferencias se reparten en tres grupos:
  - **Objetos falsos del oráculo:** 45 en `kotlin/ranges`, más `repeat`, `check` y `require`. El oráculo pasa las interfaces de Kotlin (`ClosedRange`, `Function1`) como objetos falsos del servidor.
  - **Consola y ficheros:** 34 en `kotlin/io` y `kotlin/io/path`, que tocan `System.out` y el sistema de ficheros.
  - **`kotlin/time`:** 26, porque `java.util.concurrent.TimeUnit` aún no tiene modelo.

  Lo que la stdlib aún no compila: `CharSequence` como interfaz (185 sitios), la aritmética sin signo de `Integer` y `Long` (130) y `StringBuilder.append`/`Appendable` con otros tipos (86).
- **Pendiente con causa.**
  - **Runtime compartido:** compartir el runtime de Kotlin entre varios mods no tiene caso en el modpack de Cobblemon, porque Cobblemon es su único mod Kotlin. Además exigiría enlazar un módulo con otro.
  - **Kotlin for Forge:** el lenguaje `kotlinforforge` de NeoForge se sigue rechazando hasta que un mod del corpus lo use.

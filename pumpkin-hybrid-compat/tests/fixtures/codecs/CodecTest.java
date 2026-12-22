import com.google.gson.JsonElement;
import com.google.gson.JsonParser;
import com.mojang.datafixers.util.Either;
import com.mojang.datafixers.util.Pair;
import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import com.mojang.serialization.Dynamic;
import com.mojang.serialization.DynamicOps;
import com.mojang.serialization.JsonOps;
import com.mojang.serialization.MapCodec;
import com.mojang.serialization.codecs.RecordCodecBuilder;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;

/** DataFixerUpper's own codecs, compiled with a mod: each check's number is where it fails. */
public final class CodecTest {
    record Move(String name, int power, Optional<Float> accuracy, List<String> flags) {
        static final Codec<Move> CODEC = RecordCodecBuilder.create(instance -> instance.group(
            Codec.STRING.fieldOf("name").forGetter(Move::name),
            Codec.INT.optionalFieldOf("power", 40).forGetter(Move::power),
            Codec.FLOAT.optionalFieldOf("accuracy").forGetter(Move::accuracy),
            Codec.STRING.listOf().fieldOf("flags").forGetter(Move::flags)
        ).apply(instance, Move::new));
    }

    interface Shape { String type(); }
    record Circle(double radius) implements Shape {
        static final MapCodec<Circle> CODEC = Codec.DOUBLE.fieldOf("radius").xmap(Circle::new, Circle::radius);
        public String type() { return "circle"; }
    }
    record Box(int w, int h) implements Shape {
        static final MapCodec<Box> CODEC = RecordCodecBuilder.mapCodec(instance -> instance.group(
            Codec.INT.fieldOf("w").forGetter(Box::w), Codec.INT.fieldOf("h").forGetter(Box::h)).apply(instance, Box::new));
        public String type() { return "box"; }
    }
    static final Map<String, MapCodec<? extends Shape>> SHAPES = new HashMap<>();
    static {
        SHAPES.put("circle", Circle.CODEC);
        SHAPES.put("box", Box.CODEC);
    }
    static final Codec<Shape> SHAPE = Codec.STRING.dispatch("type", Shape::type, SHAPES::get);
    static final Codec<Either<Integer, String>> EITHER = Codec.either(Codec.INT, Codec.STRING);
    static final Codec<Integer> EVEN = Codec.INT.comapFlatMap(
        n -> n % 2 == 0 ? DataResult.success(n) : DataResult.error(() -> "odd " + n), n -> n);
    static final Codec<Map<String, Integer>> SCORES = Codec.unboundedMap(Codec.STRING, Codec.INT);

    static JsonElement json(String text) { return JsonParser.parseString(text); }

    static int records() {
        JsonElement source = json("{\"name\":\"tackle\",\"accuracy\":0.5,\"flags\":[\"contact\",\"mirror\"]}");
        DataResult<Pair<Move, JsonElement>> decoded = Move.CODEC.decode(JsonOps.INSTANCE, source);
        if (decoded.result().isEmpty()) return 1;
        Move move = decoded.result().get().getFirst();
        if (!move.name().equals("tackle") || move.power() != 40) return 2;
        if (move.accuracy().orElse(0f) != 0.5f || move.flags().size() != 2 || !move.flags().get(1).equals("mirror")) return 3;
        String text = Move.CODEC.encodeStart(JsonOps.INSTANCE, new Move("ember", 45, Optional.empty(), List.of("a"))).result().get().toString();
        if (!text.equals("{\"name\":\"ember\",\"power\":45,\"flags\":[\"a\"]}")) return 4;
        return Move.CODEC.parse(JsonOps.INSTANCE, json("{\"power\":3}")).result().isPresent() ? 5 : 0;
    }

    static int dispatched() {
        Shape box = SHAPE.parse(JsonOps.INSTANCE, json("{\"type\":\"box\",\"w\":2,\"h\":3}")).getOrThrow();
        if (!(box instanceof Box b) || b.w() != 2 || b.h() != 3) return 11;
        Shape circle = SHAPE.parse(JsonOps.INSTANCE, json("{\"type\":\"circle\",\"radius\":1.5}")).getOrThrow();
        if (!(circle instanceof Circle c) || c.radius() != 1.5) return 12;
        String text = SHAPE.encodeStart(JsonOps.INSTANCE, box).getOrThrow().toString();
        return text.equals("{\"w\":2,\"h\":3,\"type\":\"box\"}") ? 0 : 13;
    }

    static int combinators() {
        if (EITHER.parse(JsonOps.INSTANCE, json("7")).getOrThrow().left().orElse(0) != 7) return 21;
        if (!EITHER.parse(JsonOps.INSTANCE, json("\"x\"")).getOrThrow().right().orElse("").equals("x")) return 22;
        if (EVEN.parse(JsonOps.INSTANCE, json("4")).getOrThrow() != 4) return 23;
        if (!EVEN.parse(JsonOps.INSTANCE, json("5")).error().get().message().equals("odd 5")) return 24;
        Map<String, Integer> scores = SCORES.parse(JsonOps.INSTANCE, json("{\"a\":1,\"b\":2}")).getOrThrow();
        if (scores.size() != 2 || scores.get("b") != 2) return 25;
        Dynamic<JsonElement> dynamic = new Dynamic<>(JsonOps.INSTANCE, json("{\"a\":{\"b\":5}}"));
        if (dynamic.get("a").get("b").asInt(0) != 5) return 26;
        return dynamic.set("c", dynamic.createString("d")).getValue().toString().equals("{\"a\":{\"b\":5},\"c\":\"d\"}") ? 0 : 27;
    }

    /** Another format's values out of JSON's, whole numbers in the smallest type. */
    static int converted() {
        String text = "{\"a\":[1,300,2.5],\"b\":{\"c\":true,\"d\":\"x\"}}";
        if (!JsonOps.INSTANCE.convertTo(JsonOps.INSTANCE, json(text)).toString().equals(text)) return 31;
        Map<JsonElement, JsonElement> added = new HashMap<>();
        added.put(json("\"k\""), json("3"));
        String merged = JsonOps.INSTANCE.mergeToMap(json("{\"j\":1}"), added).getOrThrow().toString();
        if (!merged.equals("{\"j\":1,\"k\":3}")) return 32;
        Codec<List<Pair<String, Integer>>> pairs = Codec.compoundList(Codec.STRING, Codec.INT);
        List<Pair<String, Integer>> list = pairs.parse(JsonOps.INSTANCE, json("{\"x\":1,\"y\":2}")).getOrThrow();
        if (list.size() != 2 || list.get(1).getSecond() != 2) return 33;
        int[] ints = Codec.INT_STREAM.parse(JsonOps.INSTANCE, json("[4,5,6]")).getOrThrow().limit(2).toArray();
        if (ints.length != 2 || ints[1] != 5) return 34;
        // A codec without a `toString`, whose text the combinators' names hold.
        Codec<Integer> plain = new Codec<>() {
            public <T> DataResult<Pair<Integer, T>> decode(DynamicOps<T> ops, T input) { return Codec.INT.decode(ops, input); }
            public <T> DataResult<T> encode(Integer input, DynamicOps<T> ops, T prefix) { return Codec.INT.encode(input, ops, prefix); }
        };
        // `Codec`'s constant through its subclass, as Kotlin names it.
        if (!com.mojang.serialization.codecs.PrimitiveCodec.BOOL.parse(JsonOps.INSTANCE, json("true")).getOrThrow()) return 36;
        return plain.xmap(n -> n + 1, n -> n - 1).parse(JsonOps.INSTANCE, json("8")).getOrThrow() == 9 ? 0 : 35;
    }

    public static int check() {
        int failed = records();
        if (failed == 0) failed = dispatched();
        if (failed == 0) failed = combinators();
        return failed == 0 ? converted() : failed;
    }
}

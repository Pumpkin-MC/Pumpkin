import com.google.gson.JsonElement;
import com.google.gson.JsonParser;
import com.mojang.datafixers.util.Either;
import com.mojang.datafixers.util.Pair;
import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import com.mojang.serialization.Dynamic;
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

    static int probe(Object v) {
        if (v == null) return 100;
        if (v instanceof Pair) return 101;
        if (v instanceof JsonElement) return 102;
        if (v instanceof DataResult) return 103;
        if (v instanceof String s) return 1000 + s.length();
        if (v instanceof MapCodec) return 105;
        if (v instanceof Codec) return 106;
        if (v instanceof Optional) return 107;
        if (v instanceof java.util.function.Function) return 108;
        if (v instanceof Either) return 109;
        if (v instanceof Map) return 110;
        return 111;
    }
    static final java.util.function.Function<String, String> F1 = s -> s + "1";
    static int dispatched() {
        java.util.function.Function<String, String> g = s -> s + "2";
        if (!F1.andThen(g).apply("x").equals("x12")) return 501;
        Object m = SHAPES.get("box");
        if (!(m instanceof MapCodec)) return 502;
        java.util.function.Function<String, MapCodec<? extends Shape>> gg = k -> SHAPES.get(k);
        if (!(((Object) gg.apply("box")) instanceof MapCodec)) return 503;
        java.util.function.Function<String, MapCodec<? extends Shape>> gm = SHAPES::get;
        if (!(((Object) gm.apply("box")) instanceof MapCodec)) return 504;
        java.util.function.Function<Object, Object> ds = DataResult::success;
        if (!(ds.apply(m) instanceof DataResult)) return 505;
        java.util.function.Function<String, String> plain = s -> s;
        Object r1 = plain.andThen(ds).apply("x");
        if (!(r1 instanceof DataResult)) return 1000 + probe(r1);
        Object r2 = gg.andThen(q -> "z").apply("box");
        if (!(r2 instanceof String)) return 3000 + probe(r2);
        Object r3 = gg.andThen(q -> q).apply("box");
        if (!(r3 instanceof MapCodec)) return 2000 + probe(r3);
        Object n = ((DataResult) gm.andThen(ds).apply("box")).getOrThrow();
        if (!(n instanceof MapCodec)) return 4000 + probe(n);
        java.util.function.BiFunction<Integer, Integer, Box> mk = Box::new;
        Object k1 = mk.apply(2, 3);
        if (!(k1 instanceof Box)) return 7000 + probe(k1);
        java.util.function.BiFunction<Object, Object, Object> raw = (java.util.function.BiFunction) mk;
        Object k2 = raw.apply(Integer.valueOf(2), Integer.valueOf(3));
        if (!(k2 instanceof Box)) return 7100 + probe(k2);
        Object k3 = Codec.INT.fieldOf("w").codec().parse(JsonOps.INSTANCE, json("{\"w\":2}")).getOrThrow();
        if (!(k3 instanceof Integer)) return 7200 + probe(k3);
        Object k4 = Circle.CODEC.codec().parse(JsonOps.INSTANCE, json("{\"radius\":2.5}")).getOrThrow();
        if (!(k4 instanceof Circle)) return 7300 + probe(k4);
        Object k5 = RecordCodecBuilder.<Circle>create(j -> j.group(Codec.DOUBLE.fieldOf("radius").forGetter(Circle::radius)).apply(j, Circle::new)).parse(JsonOps.INSTANCE, json("{\"radius\":2.5}")).getOrThrow();
        if (!(k5 instanceof Circle)) return 7400 + probe(k5);
        com.mojang.datafixers.kinds.App<DataResult.Mu, java.util.function.BiFunction<Integer, Integer, Box>> fn = DataResult.success(mk);
        com.mojang.datafixers.kinds.App<DataResult.Mu, Integer> two = DataResult.success(2);
        Object k6 = ((DataResult) DataResult.instance().ap2(fn, two, two)).getOrThrow();
        if (!(k6 instanceof Box)) return 7500 + probe(k6);
        MapCodec<Box> bx = RecordCodecBuilder.mapCodec(q -> q.group(
            Codec.INT.fieldOf("w").forGetter(Box::w), Codec.INT.fieldOf("h").forGetter(Box::h)).apply(q, Box::new));
        com.mojang.serialization.MapLike<JsonElement> ml = JsonOps.INSTANCE.getMap(json("{\"w\":2,\"h\":3}")).getOrThrow();
        Object p1 = ((DataResult) Codec.INT.fieldOf("w").decode(JsonOps.INSTANCE, ml)).getOrThrow();
        if (!(p1 instanceof Integer)) return 7600 + probe(p1);
        Object p2 = ((DataResult) bx.decode(JsonOps.INSTANCE, ml)).result().isPresent();
        Object p3 = ((DataResult) bx.decode(JsonOps.INSTANCE, ml)).getOrThrow();
        if (!(p3 instanceof Box)) return 7700 + probe(p3);
        Object p4 = ((DataResult) bx.codec().parse(JsonOps.INSTANCE, json("{\"w\":2,\"h\":3}"))).getOrThrow();
        if (!(p4 instanceof Box)) return 8000 + probe(p4);
        Object p5 = ((DataResult) Box.CODEC.decode(JsonOps.INSTANCE, ml)).getOrThrow();
        if (!(p5 instanceof Box)) return 8100 + probe(p5);
        Object p6 = ((DataResult) Box.CODEC.codec().parse(JsonOps.INSTANCE, json("{\"w\":2,\"h\":3}"))).getOrThrow();
        if (!(p6 instanceof Box)) return 8200 + probe(p6);
        if (n != Box.CODEC) return 8300;
        if (two != null) return 7900;
        Object n2 = ((MapCodec) n).codec().parse(JsonOps.INSTANCE, json("{\"w\":2,\"h\":3}")).getOrThrow();
        if (!(n2 instanceof Shape)) return 5000 + probe(n2);
        Object n3 = ((DataResult) ((MapCodec) n).codec().parse(JsonOps.INSTANCE, json("{\"w\":2,\"h\":3}"))).map(java.util.function.Function.identity()).getOrThrow();
        if (!(n3 instanceof Shape)) return 6000 + probe(n3);
        if (CodecTest.SHAPES.size() == 2) return 506;

        java.util.function.Function<String, MapCodec<? extends Shape>> get = SHAPES::get;
        Object xa = get.andThen(DataResult::success).apply("box");
        if (!(xa instanceof DataResult)) return 10000 + probe(xa);
        Object xb = ((DataResult) xa).getOrThrow();
        if (!(xb instanceof MapCodec)) return 20000 + probe(xb);
        Object xc = ((MapCodec) xb).decoder().parse(JsonOps.INSTANCE, json("{\"w\":2,\"h\":3}")).getOrThrow();
        if (!(xc instanceof Shape)) return 30000 + probe(xc);
        Object xd = ((MapCodec) xb).decoder().parse(JsonOps.INSTANCE, json("{\"w\":2,\"h\":3}")).map(java.util.function.Function.identity()).getOrThrow();
        if (!(xd instanceof Shape)) return 40000 + probe(xd);

        Object v = ((DataResult) SHAPE.parse(JsonOps.INSTANCE, json("{\"type\":\"box\",\"w\":2,\"h\":3}"))).getOrThrow();
        if (!(v instanceof Shape)) return probe(v);

        Shape box = SHAPE.parse(JsonOps.INSTANCE, json("{\"type\":\"box\",\"w\":2,\"h\":3}")).getOrThrow();
        if (!(box instanceof Box b) || b.w() != 2 || b.h() != 3) return 11;
        Shape circle = SHAPE.parse(JsonOps.INSTANCE, json("{\"type\":\"circle\",\"radius\":1.5}")).getOrThrow();
        if (!(circle instanceof Circle c) || c.radius() != 1.5) return 12;
        String text = SHAPE.encodeStart(JsonOps.INSTANCE, box).getOrThrow().toString();
        return text.equals("{\"type\":\"box\",\"w\":2,\"h\":3}") ? 0 : 13;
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

    public static int check() {
        int failed = records();
        if (failed == 0) failed = dispatched();
        return failed == 0 ? combinators() : failed;
    }
}

package fixture;

class Spot {
    final int x, z;
    Spot(int x, int z) { this.x = x; this.z = z; }
    @Override public String toString() { return "Spot[" + x + "," + z + "]"; }
}

final class Home extends Spot {
    Home(int x, int z) { super(x, z); }
}

final class Plain {
    final int value;
    Plain(int value) { this.value = value; }
}

public final class Texts {
    public static int described(int n, double d) {
        Object spot = (n & 1) == 0 ? new Spot(n, -n) : new Home(n, n * 2);
        Integer boxed = n;
        Double decimal = d;
        StringBuilder sb = new StringBuilder("sb").append(n);
        Object nothing = (n & 2) == 0 ? null : (Object) "text";
        String s = "at " + spot + " boxed " + boxed + " " + decimal + " " + sb + " " + nothing
            + " " + Character.valueOf((char) ('a' + (n & 7))) + Boolean.valueOf(n > 0) + Long.valueOf(n);
        return s.hashCode() ^ s.length();
    }

    public static int explicit(int n) {
        Object spot = new Home(n, 3);
        String a = spot.toString();
        String b = String.valueOf((Object) null) + String.valueOf(spot);
        return a.length() * 100 + b.hashCode();
    }

    /** `Object.toString` holds the identity hash: its text differs from the JVM's. */
    public static int objectText(int n) {
        return ("p" + new Plain(n)).length();
    }
}

package fixture.mixin;

/** A target for the injectors that act on calls and returns. */
public class Shop {
    static int records;

    static int base(int n) { return n + 1; }

    static void record(int n) { records += n; }

    public static int price(int n) { return base(n); }

    public static int total(int a, int b) { return Math.max(a, b); }

    public static int tax(int n) { return n / 10; }

    public static int discounted(int n) { return base(n) - 2; }

    public static int wrapped(int n) { return base(n); }

    /** Records unless a mixin says otherwise, then reports the total. */
    public static int recorded(int n) {
        records = 0;
        record(n);
        record(n + 1);
        return records;
    }

    public static int quoted(int n) { return n + 7; }

    /** Its argument goes through a mixin first. */
    public static int adjusted(int n, int m) { return n * 100 + m; }

    /** Its lambdas and its mixin's share one table once woven. */
    public static int picked(int n) {
        java.util.function.IntUnaryOperator twice = x -> x * 2;
        java.util.function.IntSupplier seven = () -> 7;
        return twice.applyAsInt(n) + seven.getAsInt();
    }

    public static int audited(int n) {
        record(n);
        return n * 3;
    }
}

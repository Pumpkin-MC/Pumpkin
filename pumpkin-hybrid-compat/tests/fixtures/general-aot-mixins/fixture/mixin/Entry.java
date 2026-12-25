package fixture.mixin;

import fixture.mixin.mixins.CounterAccessor;

/** Entry points of the mod, which see the woven `Counter`. */
public final class Entry {
    public static int bumped(int start, int by) {
        return new Counter(start).bump(by);
    }

    public static int doubled(int start) {
        return new Counter(start).doubled();
    }

    public static int resets(int times) {
        Counter counter = new Counter(5);
        for (int i = 0; i < times; i++) {
            counter.reset();
        }
        return counter.count();
    }

    public static int accessed(int start) {
        Counter counter = new Counter(start);
        CounterAccessor accessor = (CounterAccessor) (Object) counter;
        accessor.setCount(accessor.getCount() * 10);
        return accessor.callBump(1);
    }

    /** Its target's mixin is not woven, so the target does not run as vanilla. */
    public static int guarded(int n) {
        return Guarded.value(n);
    }

    public static int shop(int which, int n) {
        return switch (which & 15) {
            case 0 -> Shop.price(n);
            case 1 -> Shop.total(n, n / 2);
            case 2 -> Shop.tax(n);
            case 3 -> Shop.discounted(n);
            case 5 -> Shop.wrapped(n);
            case 6 -> new Counter(n).triple();
            case 7 -> Shop.recorded(n) * 1000 + Shop.adjusted(n, n * 3);
            case 8 -> Shop.quoted(n);
            case 9 -> new Counter(n).scaled(2);
            case 10 -> Shop.picked(n);
            default -> Shop.audited(n);
        };
    }
}

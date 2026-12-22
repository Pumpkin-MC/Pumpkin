/* fastutil's `DoubleDoubleImmutablePair`. Compiled into `library/`. */
package it.unimi.dsi.fastutil.doubles;

public final class DoubleDoubleImmutablePair {
    private final double left;
    private final double right;

    public DoubleDoubleImmutablePair(double left, double right) {
        this.left = left;
        this.right = right;
    }

    public static DoubleDoubleImmutablePair of(double left, double right) {
        return new DoubleDoubleImmutablePair(left, right);
    }

    public double leftDouble() {
        return left;
    }

    public double rightDouble() {
        return right;
    }
}

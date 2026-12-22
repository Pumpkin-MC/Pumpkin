/* fastutil's `DoubleList`, as Minecraft's shapes and entities use it. shortcut: a list of its own, not a `java.util.List`. Compiled into `library/`. */
package it.unimi.dsi.fastutil.doubles;

public interface DoubleList extends Iterable<Double> {
    double getDouble(int index);

    int size();

    boolean isEmpty();

    boolean add(double value);

    DoubleListIterator iterator();

    double[] toDoubleArray();
}

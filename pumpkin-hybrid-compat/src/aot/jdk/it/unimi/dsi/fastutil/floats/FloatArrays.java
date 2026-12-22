/* fastutil's `FloatArrays`. shortcut: an insertion sort, for the few heights an entity steps to; sort by halves when a mod sorts many. Compiled into `library/`. */
package it.unimi.dsi.fastutil.floats;

public final class FloatArrays {
    private FloatArrays() {}

    public static void unstableSort(float[] values) {
        for (int i = 1; i < values.length; i++) {
            float value = values[i];
            int at = i - 1;
            while (at >= 0 && Float.compare(values[at], value) > 0) {
                values[at + 1] = values[at];
                at--;
            }
            values[at + 1] = value;
        }
    }
}

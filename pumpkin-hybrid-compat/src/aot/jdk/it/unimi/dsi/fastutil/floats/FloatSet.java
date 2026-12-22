/* fastutil's `FloatSet`, as `Entity.collectCandidateStepUpHeights` uses it. Compiled into `library/`. */
package it.unimi.dsi.fastutil.floats;

public interface FloatSet {
    boolean add(float value);

    boolean contains(float value);

    int size();

    float[] toFloatArray();
}

/* Commons Lang's, compiled with Minecraft's own classes, which use it. */
package org.apache.commons.lang3.mutable;

public class MutableObject<T> {
    private T value;

    public MutableObject() {}

    public MutableObject(T value) {
        this.value = value;
    }

    public T getValue() {
        return value;
    }

    public void setValue(T value) {
        this.value = value;
    }
}

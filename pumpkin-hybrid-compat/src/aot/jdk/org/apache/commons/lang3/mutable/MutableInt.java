/* Commons Lang's, compiled with Minecraft's own classes, which use it. */
package org.apache.commons.lang3.mutable;

public class MutableInt {
    private int value;

    public MutableInt() {}

    public MutableInt(int value) {
        this.value = value;
    }

    public Integer getValue() {
        return value;
    }

    public void setValue(int value) {
        this.value = value;
    }

    public int intValue() {
        return value;
    }

    public void increment() {
        value++;
    }

    public void decrement() {
        value--;
    }

    public int incrementAndGet() {
        return ++value;
    }

    public int decrementAndGet() {
        return --value;
    }
}

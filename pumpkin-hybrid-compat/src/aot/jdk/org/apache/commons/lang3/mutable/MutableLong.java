/* Commons Lang's, compiled with Minecraft's own classes, which use it. */
package org.apache.commons.lang3.mutable;

public class MutableLong {
    private long value;

    public MutableLong() {}

    public MutableLong(long value) {
        this.value = value;
    }

    public Long getValue() {
        return value;
    }

    public void setValue(long value) {
        this.value = value;
    }

    public long longValue() {
        return value;
    }

    public void increment() {
        value++;
    }

    public void decrement() {
        value--;
    }

    public long incrementAndGet() {
        return ++value;
    }

    public long decrementAndGet() {
        return --value;
    }
}

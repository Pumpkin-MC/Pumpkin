/*
 * fastutil's `Long2ObjectOpenHashMap`: open addressing with linear probing over
 * `HashCommon.mix`, a power-of-two table grown at three quarters and backward-shift removal,
 * so keys such as `BlockPos.asLong` spread as in fastutil. See `Long2ObjectMap`.
 */
package it.unimi.dsi.fastutil.longs;

import java.util.function.BiFunction;

public class Long2ObjectOpenHashMap<V> implements Long2ObjectMap<V> {
    long[] key = new long[16];
    Object[] value = new Object[16];
    boolean[] used = new boolean[16];
    int mask = 15;
    int size;

    public Long2ObjectOpenHashMap() {}

    /** fastutil's `HashCommon.mix(long)`. */
    static long mix(long x) {
        long h = x * 0x9E3779B97F4A7C15L;
        h ^= h >>> 32;
        return h ^ (h >>> 16);
    }

    int find(long k) {
        int pos = (int) mix(k) & mask;
        while (used[pos]) {
            if (key[pos] == k) {
                return pos;
            }
            pos = (pos + 1) & mask;
        }
        return -(pos + 1);
    }

    @SuppressWarnings("unchecked")
    public V get(long k) {
        int pos = find(k);
        return pos < 0 ? null : (V) value[pos];
    }

    @SuppressWarnings("unchecked")
    public V put(long k, V v) {
        int pos = find(k);
        if (pos >= 0) {
            V old = (V) value[pos];
            value[pos] = v;
            return old;
        }
        insert(-pos - 1, k, v);
        return null;
    }

    void insert(int pos, long k, Object v) {
        used[pos] = true;
        key[pos] = k;
        value[pos] = v;
        if (++size > (mask + 1) * 3 / 4) {
            rehash((mask + 1) * 2);
        }
    }

    void rehash(int capacity) {
        long[] oldKey = key;
        Object[] oldValue = value;
        boolean[] oldUsed = used;
        key = new long[capacity];
        value = new Object[capacity];
        used = new boolean[capacity];
        mask = capacity - 1;
        for (int i = 0; i < oldUsed.length; i++) {
            if (oldUsed[i]) {
                int pos = (int) mix(oldKey[i]) & mask;
                while (used[pos]) {
                    pos = (pos + 1) & mask;
                }
                used[pos] = true;
                key[pos] = oldKey[i];
                value[pos] = oldValue[i];
            }
        }
    }

    @SuppressWarnings("unchecked")
    public V remove(long k) {
        int pos = find(k);
        if (pos < 0) {
            return null;
        }
        V old = (V) value[pos];
        size--;
        shiftKeys(pos);
        return old;
    }

    /** fastutil's backward-shift deletion, which keeps every probe sequence whole. */
    void shiftKeys(int pos) {
        for (;;) {
            int last = pos;
            pos = (last + 1) & mask;
            for (;;) {
                if (!used[pos]) {
                    used[last] = false;
                    value[last] = null;
                    return;
                }
                int slot = (int) mix(key[pos]) & mask;
                if (last <= pos ? last >= slot || slot > pos : last >= slot && slot > pos) {
                    break;
                }
                pos = (pos + 1) & mask;
            }
            key[last] = key[pos];
            value[last] = value[pos];
        }
    }

    public boolean containsKey(long k) {
        return find(k) >= 0;
    }

    public int size() {
        return size;
    }

    public boolean isEmpty() {
        return size == 0;
    }

    public void clear() {
        if (size == 0) {
            return;
        }
        size = 0;
        java.util.Arrays.fill(used, false);
        java.util.Arrays.fill(value, null);
    }

    /** fastutil's: the function sees `null` for a missing key, and a `null` result removes. */
    @SuppressWarnings("unchecked")
    public V compute(long k, BiFunction<? super Long, ? super V, ? extends V> remapping) {
        int pos = find(k);
        V old = pos < 0 ? null : (V) value[pos];
        V v = remapping.apply(k, old);
        if (v == null) {
            if (pos >= 0) {
                size--;
                shiftKeys(pos);
            }
            return null;
        }
        if (pos >= 0) {
            value[pos] = v;
        } else {
            insert(-find(k) - 1, k, v);
        }
        return v;
    }

    /** fastutil's: the function's result is kept, `null` included. */
    @SuppressWarnings("unchecked")
    public V computeIfAbsent(long k, Long2ObjectFunction<? extends V> mapping) {
        int pos = find(k);
        if (pos >= 0) {
            return (V) value[pos];
        }
        V v = mapping.get(k);
        put(k, v);
        return v;
    }

    static final class Entry<V> implements Long2ObjectMap.Entry<V> {
        final long key;
        final V value;

        Entry(long key, V value) {
            this.key = key;
            this.value = value;
        }

        public long getLongKey() {
            return key;
        }

        public V getValue() {
            return value;
        }
    }
}

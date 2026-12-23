/*
 * Kotlin's `ArrayDeque` in place of the library's, which extends the JDK's `AbstractList`.
 * shortcut: a circular array with what the mods call, and no `List`; add the rest when a mod
 * uses it as one.
 */
package kotlin.collections;

import java.util.NoSuchElementException;

public final class ArrayDeque<E> {
    private Object[] elements = new Object[16];
    private int head;
    private int size;

    public ArrayDeque() {}

    public int size() {
        return size;
    }

    public boolean isEmpty() {
        return size == 0;
    }

    @SuppressWarnings("unchecked")
    public E get(int index) {
        if (index < 0 || index >= size) {
            throw new IndexOutOfBoundsException("index: " + index + ", size: " + size);
        }
        return (E) elements[(head + index) % elements.length];
    }

    private void grow() {
        if (size < elements.length) {
            return;
        }
        Object[] bigger = new Object[elements.length * 2];
        for (int i = 0; i < size; i++) {
            bigger[i] = elements[(head + i) % elements.length];
        }
        elements = bigger;
        head = 0;
    }

    public void addFirst(E element) {
        grow();
        head = (head - 1 + elements.length) % elements.length;
        elements[head] = element;
        size++;
    }

    public void addLast(E element) {
        grow();
        elements[(head + size) % elements.length] = element;
        size++;
    }

    public E removeFirst() {
        if (size == 0) {
            throw new NoSuchElementException("ArrayDeque is empty.");
        }
        E element = get(0);
        elements[head] = null;
        head = (head + 1) % elements.length;
        size--;
        return element;
    }

    public E removeLast() {
        if (size == 0) {
            throw new NoSuchElementException("ArrayDeque is empty.");
        }
        E element = get(size - 1);
        elements[(head + size - 1) % elements.length] = null;
        size--;
        return element;
    }
}

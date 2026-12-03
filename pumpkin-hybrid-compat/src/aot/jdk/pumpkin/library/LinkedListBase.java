/*
 * The library's `java.util.LinkedList`: what a mod's `new LinkedList()` makes and the superclass
 * of a mod's class that extends it (`mixins::collection_bases`). A list and a `Queue` over the
 * library's `AbstractCollection`, whose elements a modelled `ArrayList` keeps. Its `add` and
 * `addAll` go through the mod's overrides, as `LinkedList`'s do.
 * shortcut: `instanceof LinkedList` and `Deque` are false for the mod's objects, and
 * `listIterator` and `subList` throw; model them when a mod depends on either.
 * Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/pumpkin/library/LinkedListBase.java
 */
package pumpkin.library;

import java.util.AbstractCollection;
import java.util.ArrayList;
import java.util.Collection;
import java.util.Iterator;
import java.util.List;
import java.util.ListIterator;
import java.util.NoSuchElementException;
import java.util.Queue;

public class LinkedListBase<E> extends AbstractCollection<E> implements List<E>, Queue<E> {
    private final ArrayList<E> elements = new ArrayList<>();

    public LinkedListBase() {}

    /** As the JDK's: each element through `addAll`, which the mod's class may override. */
    public LinkedListBase(Collection<? extends E> c) {
        addAll(c);
    }

    public Iterator<E> iterator() {
        return elements.iterator();
    }

    public int size() {
        return elements.size();
    }

    public boolean isEmpty() {
        return elements.isEmpty();
    }

    public boolean contains(Object o) {
        return elements.contains(o);
    }

    public boolean add(E e) {
        return elements.add(e);
    }

    public boolean remove(Object o) {
        return elements.remove(o);
    }

    public void clear() {
        elements.clear();
    }

    public boolean addAll(Collection<? extends E> c) {
        boolean changed = false;
        for (E e : c) {
            changed |= add(e);
        }
        return changed;
    }

    public boolean addAll(int index, Collection<? extends E> c) {
        int at = index;
        for (E e : c) {
            add(at++, e);
        }
        return at != index;
    }

    public E get(int index) {
        return elements.get(index);
    }

    public E set(int index, E element) {
        return elements.set(index, element);
    }

    public void add(int index, E element) {
        elements.add(index, element);
    }

    public E remove(int index) {
        return elements.remove(index);
    }

    public int indexOf(Object o) {
        return elements.indexOf(o);
    }

    public int lastIndexOf(Object o) {
        for (int i = elements.size() - 1; i >= 0; i--) {
            Object e = elements.get(i);
            if (o == null ? e == null : o.equals(e)) {
                return i;
            }
        }
        return -1;
    }

    public ListIterator<E> listIterator() {
        throw new UnsupportedOperationException("listIterator");
    }

    public ListIterator<E> listIterator(int index) {
        throw new UnsupportedOperationException("listIterator");
    }

    public List<E> subList(int fromIndex, int toIndex) {
        throw new UnsupportedOperationException("subList");
    }

    public E getFirst() {
        if (elements.isEmpty()) {
            throw new java.util.NoSuchElementException();
        }
        return elements.get(0);
    }

    public E getLast() {
        if (elements.isEmpty()) {
            throw new java.util.NoSuchElementException();
        }
        return elements.get(elements.size() - 1);
    }

    public E removeFirst() {
        if (elements.isEmpty()) {
            throw new java.util.NoSuchElementException();
        }
        return elements.remove(0);
    }

    public E removeLast() {
        if (elements.isEmpty()) {
            throw new java.util.NoSuchElementException();
        }
        return elements.remove(elements.size() - 1);
    }

    public void addFirst(E e) {
        add(0, e);
    }

    public void addLast(E e) {
        add(e);
    }

    public boolean offer(E e) {
        return add(e);
    }

    public E poll() {
        return elements.isEmpty() ? null : elements.remove(0);
    }

    public E peek() {
        return elements.isEmpty() ? null : elements.get(0);
    }

    public E element() {
        return getFirst();
    }

    public E remove() {
        return removeFirst();
    }
}

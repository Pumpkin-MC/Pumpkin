/*
 * `Stream.builder()`: the elements in the order added. Compiled into `library/` by
 *   javac --release 25 -d <out> -sourcepath src/aot/jdk src/aot/jdk/pumpkin/library/StreamBuilder.java
 */
package pumpkin.library;

import java.util.ArrayList;
import java.util.function.Consumer;

public final class StreamBuilder implements Consumer<Object> {
    private final ArrayList<Object> elements = new ArrayList<>();

    @Override
    public void accept(Object value) {
        elements.add(value);
    }

    public StreamBuilder add(Object value) {
        elements.add(value);
        return this;
    }

    public ListStream build() {
        return ListStream.of(elements);
    }
}

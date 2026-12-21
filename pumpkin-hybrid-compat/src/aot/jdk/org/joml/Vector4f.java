/*
 * Minimal `org.joml.Vector4f` model for the general AOT compiler, used by Gson adapters and
 * shared data structures.
 * Compiled into `jdk/library/` by:
 *   javac --release 25 -d <out> src/aot/jdk/org/joml/Vector4f.java
 */
package org.joml;

public class Vector4f {
    public float x;
    public float y;
    public float z;
    public float w;

    public Vector4f() {
    }

    public Vector4f(float d) {
        this(d, d, d, d);
    }

    public Vector4f(float x, float y, float z, float w) {
        this.x = x;
        this.y = y;
        this.z = z;
        this.w = w;
    }

    public Vector4f(Vector4f v) {
        this.x = v.x;
        this.y = v.y;
        this.z = v.z;
        this.w = v.w;
    }

    public float x() {
        return x;
    }

    public float y() {
        return y;
    }

    public float z() {
        return z;
    }

    public float w() {
        return w;
    }

    public Vector4f set(float x, float y, float z, float w) {
        this.x = x;
        this.y = y;
        this.z = z;
        this.w = w;
        return this;
    }

    public Vector4f set(Vector4f v) {
        this.x = v.x;
        this.y = v.y;
        this.z = v.z;
        this.w = v.w;
        return this;
    }

    @Override
    public int hashCode() {
        int result = Float.floatToIntBits(x);
        result = 31 * result + Float.floatToIntBits(y);
        result = 31 * result + Float.floatToIntBits(z);
        result = 31 * result + Float.floatToIntBits(w);
        return result;
    }

    @Override
    public boolean equals(Object obj) {
        return obj instanceof Vector4f other
            && Float.floatToIntBits(x) == Float.floatToIntBits(other.x)
            && Float.floatToIntBits(y) == Float.floatToIntBits(other.y)
            && Float.floatToIntBits(z) == Float.floatToIntBits(other.z)
            && Float.floatToIntBits(w) == Float.floatToIntBits(other.w);
    }
}

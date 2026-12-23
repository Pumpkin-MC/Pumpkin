/* What JOML, taken from the 1.21.1 server (`remap::official`), asks of its own internals, with
 * its default options: no Unsafe, no fast sine, no `fma`. */
package org.joml;

public class MemUtil {
    public static final MemUtil INSTANCE = new MemUtil();

    public void copy(Matrix3f from, float[] to, int at) {
        to[at] = from.m00;
        to[at + 1] = from.m01;
        to[at + 2] = from.m02;
        to[at + 3] = from.m10;
        to[at + 4] = from.m11;
        to[at + 5] = from.m12;
        to[at + 6] = from.m20;
        to[at + 7] = from.m21;
        to[at + 8] = from.m22;
    }

    public void copy(float[] from, int at, Matrix3f to) {
        to.m00 = from[at];
        to.m01 = from[at + 1];
        to.m02 = from[at + 2];
        to.m10 = from[at + 3];
        to.m11 = from[at + 4];
        to.m12 = from[at + 5];
        to.m20 = from[at + 6];
        to.m21 = from[at + 7];
        to.m22 = from[at + 8];
    }

    public float get(Matrix3f of, int column, int row) {
        float[] all = new float[9];
        copy(of, all, 0);
        return all[column * 3 + row];
    }

    public Matrix3f set(Matrix3f in, int column, int row, float value) {
        float[] all = new float[9];
        copy(in, all, 0);
        all[column * 3 + row] = value;
        copy(all, 0, in);
        return in;
    }

    public void identity(Matrix3f of) {
        copy(new float[] {1, 0, 0, 0, 1, 0, 0, 0, 1}, 0, of);
    }

    public void zero(Matrix3f of) {
        copy(new float[9], 0, of);
    }

    public void swap(Matrix3f a, Matrix3f b) {
        float[] first = new float[9];
        float[] second = new float[9];
        copy(a, first, 0);
        copy(b, second, 0);
        copy(second, 0, a);
        copy(first, 0, b);
    }
}

// Runs a freestanding wasm32 build of a header parity driver and prints its output.
import { readFileSync } from "node:fs";

const module = new WebAssembly.Module(readFileSync(process.argv[2]));
const imports = WebAssembly.Module.imports(module);
if (imports.length !== 0) {
    console.error("parity.wasm must not import anything:", imports);
    process.exit(1);
}
const { exports } = new WebAssembly.Instance(module, {});
const ptr = exports.parity_run() >>> 0;
const bytes = new Uint8Array(exports.memory.buffer, ptr, exports.parity_len() >>> 0);
process.stdout.write(bytes);

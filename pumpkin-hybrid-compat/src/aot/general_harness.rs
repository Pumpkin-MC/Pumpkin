//! A deterministic stand-in for the server behind a module's host interfaces, for comparing
//! the module with the JVM: `Oracle.java` gives every interface a `Proxy` that behaves the
//! same. Each call is recorded as `name#handle(arguments)` and returns a value made from the
//! receiver's handle: `name#handle` for a string, the handle's parity for a boolean, `handle *
//! 10 + arguments` for a number and the object of handle + 100 for a server object.

use crate::Result;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;

struct Host {
    /// Name and descriptor by table slot.
    slots: Vec<(String, String)>,
    string_id: i64,
    foreign_id: i64,
    /// One wrapper per handle, so the module sees Java's identity.
    wrappers: HashMap<i64, Box<[i64; 3]>>,
    /// Strings of the current case, alive until it ends.
    strings: Vec<Box<[u64]>>,
    transcript: Vec<String>,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

fn with_host<T>(action: impl FnOnce(&mut Host) -> T) -> T {
    HOST.with(|host| action(host.borrow_mut().as_mut().expect("anfitrión preparado")))
}

impl Host {
    fn wrapper(&mut self, handle: i64) -> i64 {
        let foreign_id = self.foreign_id;
        let wrapper = self
            .wrappers
            .entry(handle)
            .or_insert_with(|| Box::new([foreign_id, handle, 0]));
        wrapper.as_ptr() as i64
    }

    /// A string with the module's layout: the object, then its `char[]`.
    fn string(&mut self, text: &str) -> i64 {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut words = vec![0_u64; 3 + units.len().div_ceil(4)];
        let base = words.as_mut_ptr();
        words[0] = self.string_id as u64;
        // SAFETY: the array starts at word 2 of this allocation, which the box keeps alive.
        words[1] = unsafe { base.add(2) } as u64;
        words[2] = (units.len() as u64) | ((super::general::char_tag() as u64) << 32);
        let bytes = words.as_mut_ptr().cast::<u16>();
        for (index, unit) in units.iter().enumerate() {
            // SAFETY: the units fit in the words after the header.
            unsafe { bytes.add(12 + index).write(*unit) };
        }
        let boxed = words.into_boxed_slice();
        let pointer = boxed.as_ptr() as i64;
        self.strings.push(boxed);
        pointer
    }
}

/// The text of a module string.
fn read_string(pointer: i64) -> String {
    if pointer == 0 {
        return "null".to_owned();
    }
    // SAFETY: the module passes its strings, whose layout `Host::string` mirrors.
    unsafe {
        let array = *((pointer + 8) as *const i64);
        let length = *(array as *const i32) as usize;
        let units = std::slice::from_raw_parts((array + 8) as *const u16, length);
        String::from_utf16_lossy(units)
    }
}

fn handle_of(wrapper: i64, foreign: i64) -> Option<i64> {
    // SAFETY: a reference the module passes is one of its objects or a wrapper this host made,
    // both with their class id first.
    (wrapper != 0 && unsafe { *(wrapper as *const i64) } == foreign)
        .then(|| unsafe { *((wrapper + 8) as *const i64) })
}

/// The parameters of a descriptor, one character or `L…;` each.
fn parameters(descriptor: &str) -> Vec<String> {
    let inner = descriptor
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .map_or("", |(parameters, _)| parameters);
    let mut list = Vec::new();
    let mut rest = inner;
    while let Some(first) = rest.chars().next() {
        if first == 'L' {
            let end = rest.find(';').map_or(rest.len(), |end| end + 1);
            list.push(rest[..end].to_owned());
            rest = &rest[end..];
        } else {
            list.push(first.to_string());
            rest = &rest[1..];
        }
    }
    list
}

fn call(slot: i64, receiver: i64, arguments: &[i64]) -> i64 {
    with_host(|host| {
        let (name, descriptor) = host.slots[slot as usize].clone();
        let foreign = host.foreign_id;
        let handle = handle_of(receiver, foreign).unwrap_or(0);
        let mut rendered = String::new();
        for (index, (kind, &word)) in parameters(&descriptor).iter().zip(arguments).enumerate() {
            if index > 0 {
                rendered.push(',');
            }
            match kind.as_str() {
                "Ljava/lang/String;" if word == 0 => rendered.push_str("null"),
                "Ljava/lang/String;" => {
                    let _ = write!(rendered, "\"{}\"", read_string(word));
                }
                "J" => {
                    let _ = write!(rendered, "{word}");
                }
                // As the JVM's proxy renders a `Number`: its `longValue`.
                "F" => {
                    let _ = write!(rendered, "{}", f32::from_bits(word as u32) as i64);
                }
                "D" => {
                    let _ = write!(rendered, "{}", f64::from_bits(word as u64) as i64);
                }
                // A module object is no proxy of the JVM's host, which renders it `#null`.
                kind if kind.starts_with('L') => match handle_of(word, foreign) {
                    Some(other) => {
                        let _ = write!(rendered, "#{other}");
                    }
                    None if word != 0 => rendered.push_str("#null"),
                    None => rendered.push_str("null"),
                },
                // The module sign-extends `int` arguments; Java's narrow types keep their value.
                _ => {
                    let _ = write!(rendered, "{}", word as i32);
                }
            }
        }
        host.transcript.push(format!("{name}#{handle}({rendered})"));
        let count = arguments.len() as i64;
        let returned = descriptor.rsplit(')').next().unwrap_or("V");
        match returned {
            "V" => 0,
            "Z" => handle & 1,
            "B" => i64::from((handle * 10 + count) as i8),
            "S" => i64::from((handle * 10 + count) as i16),
            "C" => i64::from((handle * 10 + count) as u16),
            "I" | "J" => handle * 10 + count,
            "F" => i64::from(((handle * 10 + count) as f32).to_bits()),
            "D" => ((handle * 10 + count) as f64).to_bits() as i64,
            "Ljava/lang/String;" => host.string(&format!("{name}#{handle}")),
            _ => host.wrapper(handle + 100),
        }
    })
}

extern "C" fn host_0(slot: i64, receiver: i64, _: i64, _: i64) -> i64 {
    call(slot, receiver, &[])
}

extern "C" fn host_1(slot: i64, receiver: i64, a: i64, _: i64, _: i64) -> i64 {
    call(slot, receiver, &[a])
}

extern "C" fn host_2(slot: i64, receiver: i64, a: i64, b: i64, _: i64, _: i64) -> i64 {
    call(slot, receiver, &[a, b])
}

extern "C" fn host_3(slot: i64, receiver: i64, a: i64, b: i64, c: i64, _: i64, _: i64) -> i64 {
    call(slot, receiver, &[a, b, c])
}

extern "C" fn host_4(
    slot: i64,
    receiver: i64,
    a: i64,
    b: i64,
    c: i64,
    d: i64,
    _: i64,
    _: i64,
) -> i64 {
    call(slot, receiver, &[a, b, c, d])
}

extern "C" fn host_5(
    slot: i64,
    receiver: i64,
    a: i64,
    b: i64,
    c: i64,
    d: i64,
    e: i64,
    _: i64,
    _: i64,
) -> i64 {
    call(slot, receiver, &[a, b, c, d, e])
}

extern "C" fn host_6(
    slot: i64,
    receiver: i64,
    a: i64,
    b: i64,
    c: i64,
    d: i64,
    e: i64,
    f: i64,
    _: i64,
    _: i64,
) -> i64 {
    call(slot, receiver, &[a, b, c, d, e, f])
}

extern "C" fn host_7(
    slot: i64,
    receiver: i64,
    a: i64,
    b: i64,
    c: i64,
    d: i64,
    e: i64,
    f: i64,
    g: i64,
    _: i64,
    _: i64,
) -> i64 {
    call(slot, receiver, &[a, b, c, d, e, f, g])
}

extern "C" fn host_8(
    slot: i64,
    receiver: i64,
    a: i64,
    b: i64,
    c: i64,
    d: i64,
    e: i64,
    f: i64,
    g: i64,
    h: i64,
    _: i64,
    _: i64,
) -> i64 {
    call(slot, receiver, &[a, b, c, d, e, f, g, h])
}

/// Fills the module's host table from `host.tsv` and reads its class ids.
pub fn prepare(library: &libloading::Library, out: &std::path::Path) -> Result<()> {
    let mut slots = Vec::new();
    for line in std::fs::read_to_string(out.join("host.tsv"))
        .unwrap_or_default()
        .lines()
    {
        let fields: Vec<&str> = line.split('\t').collect();
        if let [_, _, name, descriptor] = fields.as_slice() {
            slots.push(((*name).to_owned(), (*descriptor).to_owned()));
        }
    }
    // SAFETY: the module exports these symbols with these types.
    let (string_id, foreign_id, table) = unsafe {
        let string_id: libloading::Symbol<'_, *const i64> =
            library.get(b"pumpkin_aot_string_id")?;
        let foreign_id: libloading::Symbol<'_, *const i64> =
            library.get(b"pumpkin_aot_foreign_id")?;
        let table: libloading::Symbol<'_, *mut usize> = library.get(b"pumpkin_aot_host")?;
        (**string_id, **foreign_id, *table)
    };
    for (slot, (_, descriptor)) in slots.iter().enumerate() {
        let function: usize = match parameters(descriptor).len() {
            0 => host_0 as *const () as usize,
            1 => host_1 as *const () as usize,
            2 => host_2 as *const () as usize,
            3 => host_3 as *const () as usize,
            4 => host_4 as *const () as usize,
            5 => host_5 as *const () as usize,
            6 => host_6 as *const () as usize,
            7 => host_7 as *const () as usize,
            _ => host_8 as *const () as usize,
        };
        // SAFETY: the table has one word per slot of `host.tsv`.
        unsafe { table.add(slot).write(function) };
    }
    HOST.with(|host| {
        *host.borrow_mut() = Some(Host {
            slots,
            string_id,
            foreign_id,
            wrappers: HashMap::new(),
            strings: Vec::new(),
            transcript: Vec::new(),
        });
    });
    Ok(())
}

/// The argument words of a case: raw bits, `s<hex UTF-8>` for a string and `h<handle>` for a
/// server object (`h0` is null).
pub fn arguments(tokens: &str) -> Result<Vec<i64>> {
    tokens
        .split(',')
        .filter(|token| !token.is_empty())
        .map(|token| {
            if let Some(hex) = token.strip_prefix('s') {
                let bytes = (0..hex.len())
                    .step_by(2)
                    .map(|at| u8::from_str_radix(&hex[at..at + 2], 16))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let text = String::from_utf8(bytes)?;
                Ok(with_host(|host| host.string(&text)))
            } else if let Some(handle) = token.strip_prefix('h') {
                let handle: i64 = handle.parse()?;
                Ok(if handle == 0 {
                    0
                } else {
                    with_host(|host| host.wrapper(handle))
                })
            } else {
                Ok(u64::from_str_radix(token, 16)? as i64)
            }
        })
        .collect()
}

/// The calls of the case, which then ends: its strings are released.
pub fn finish() -> String {
    with_host(|host| {
        host.strings.clear();
        std::mem::take(&mut host.transcript).join("|")
    })
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "set PUMPKIN_AOT_HOST_JARS to app.jar:api.jar of tests/fixtures/general-aot-host"]
    fn calls_the_server_through_its_interfaces_like_java() {
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
        let jars = std::env::var("PUMPKIN_AOT_HOST_JARS").expect("PUMPKIN_AOT_HOST_JARS");
        let (app, api) = jars.split_once(':').expect("app.jar:api.jar");
        let compiled = super::super::general::compile_jars(
            std::path::Path::new(app),
            &[std::path::Path::new(api)],
        )
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let object = directory.path().join("module.o");
        let library = directory.path().join("module.so");
        std::fs::write(&object, &compiled.object).unwrap();
        super::super::general::link_module(&object, &library).unwrap();
        let host: String = compiled
            .host_slots
            .iter()
            .map(|(slot, (class, name, descriptor))| {
                format!("{slot}\t{class}\t{name}\t{descriptor}\n")
            })
            .collect();
        std::fs::write(directory.path().join("host.tsv"), host).unwrap();
        // SAFETY: the module was just linked.
        let module = unsafe { libloading::Library::new(&library) }.unwrap();
        super::prepare(&module, directory.path()).unwrap();
        let call = |name: &str, tokens: &str| {
            let export = compiled
                .exports
                .iter()
                .find(|export| export.name == name)
                .unwrap_or_else(|| panic!("{name} not compiled"));
            let arguments = super::arguments(tokens).unwrap();
            // SAFETY: every export takes this ABI.
            let entry: libloading::Symbol<'_, Entry> =
                unsafe { module.get(export.symbol.as_bytes()) }.unwrap();
            let mut out = 0;
            // SAFETY: one slot per parameter.
            let status = unsafe { entry(arguments.as_ptr(), &raw mut out) };
            (status, out, super::finish())
        };
        // Handle 1 has the permission (odd), handle 2 does not; values the JVM's proxy gave.
        assert_eq!(
            call("greet", "h1,s68656c6c6f"),
            (
                0,
                1,
                "hasPermission#1(\"greet.hello\")|getName#1()|sendMessage#1(\"Hello getName#1 from /hello\")"
                    .to_owned()
            )
        );
        assert_eq!(
            call("greet", "h2,s61").2,
            "hasPermission#2(\"greet.a\")|sendMessage#2(\"No permission for a\")"
        );
        // The same server object for the same handle: `==` holds.
        assert_eq!(call("target", "h1,ffffffff").1, 1);
        assert_eq!(call("named", "h0,s61").0, 2, "NullPointerException");
        // A plugin class over a server class: `this` is the server's block, h3.
        let five = format!("{:x}", 5.0_f64.to_bits());
        assert_eq!(
            call("fallOn", &format!("h3,h1,h2,{five}")),
            (
                0,
                0,
                "isShiftKeyDown#2()|causeFallDamage#2(5,0)|getDeltaMovement#2()|get.y#102()|instanceof#2()|<init>#0(1,2,3)|get.x#100()|get.y#100()|static.OVERWORLD#0()|setDeltaMovement#2(1000,1000,0)"
                    .to_owned()
            )
        );
        // An `Iterable` the server returns iterates there; an even handle has no next.
        assert_eq!(
            call("count", "h2"),
            (0, 0, "around#2()|iterator#102()|hasNext#202()".to_owned())
        );
        // An array of a plugin's class over a server one, whose type the module does not record.
        assert_eq!(call("copied", "3"), (0, 3, String::new()));
        // Crouching keeps the server's own `Block.fallOn`.
        assert_eq!(
            call("fallOn", &format!("h3,h1,h1,{five}")).2,
            "isShiftKeyDown#1()|super.fallOn#3(#1,#1,5)"
        );
    }
}

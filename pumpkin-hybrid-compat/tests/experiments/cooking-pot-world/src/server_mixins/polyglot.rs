//! GraalVM's polyglot API (`org.graalvm.polyglot`) for a mod's JavaScript, on an embedded
//! QuickJS: Cobblemon runs Pokémon Showdown's battle simulator through it. A `Context` is one
//! QuickJS context with GraalJS's CommonJS `require` (`js.commonjs-require-cwd` and
//! `js.commonjs-core-modules-replacements`); a `Value` is a JavaScript value it keeps. The
//! module's objects reach the script with their `@HostAccess.Export` methods, which the
//! compiler exports (`mixins::script_exports`) and the script calls through the module.
//! After each `eval` and `execute` the context runs its pending jobs, so a battle's
//! asynchronous stream advances inside the call, as GraalJS's single thread does.

use super::{MODULE, Object, add, argument};
use pumpkin_hybrid_compat::aot::general_runtime::{is_array, read_array, read_string, string};
use rquickjs::{
    Context, Ctx, Function, Object as JsObject, Persistent, Runtime, Value,
    context::EvalOptions,
    function::{Rest, This},
};
use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError};

/// A polyglot object of the server.
#[derive(Clone)]
pub(super) enum Polyglot {
    /// `HostAccess`, its builder and `PolyglotAccess`: the script's access, which the server
    /// fixes (the `@HostAccess.Export` methods of the module's objects).
    Access,
    /// A `FileSystem`: the server reads the scripts from the `require` root.
    FileSystem,
    Builder(Arc<Mutex<Options>>),
    Context(Arc<Script>),
    Value(Arc<Script>, Arc<Persistent<Value<'static>>>),
}

#[derive(Default)]
pub(super) struct Options {
    /// `js.commonjs-require-cwd`, relative to the server's directory.
    root: String,
    /// `js.commonjs-core-modules-replacements`: Node's core modules by the packages that
    /// replace them.
    replacements: Vec<(String, String)>,
}

pub(super) struct Script {
    runtime: Runtime,
    context: Context,
}

thread_local! {
    /// The context a script is running in on this thread: a call the script makes into the
    /// module that comes back to the script runs in it, as GraalJS re-enters its context.
    static RUNNING: RefCell<Option<Ctx<'static>>> = const { RefCell::new(None) };
}

/// GraalJS's CommonJS `require` over the root's files: relative and absolute paths, the
/// `node_modules` of each directory up to the root, `package.json`'s `main`, and the core
/// modules' replacements.
const PRELUDE: &str = r#"(function (root, replacements) {
  const cache = {};
  const file = (path) => __pumpkin.isFile(path);
  function resolve(from, name) {
    if (replacements[name]) name = replacements[name];
    let base = null;
    if (name.startsWith('/')) base = __pumpkin.normalize(name);
    else if (name.startsWith('./') || name.startsWith('../')) base = __pumpkin.normalize(from + '/' + name);
    else {
      for (let dir = from; ; dir = __pumpkin.normalize(dir + '/..')) {
        const candidate = __pumpkin.normalize(dir + '/node_modules/' + name);
        if (__pumpkin.exists(candidate) || file(candidate + '.js')) { base = candidate; break; }
        if (dir === root || dir === '/') return null;
      }
    }
    for (const candidate of [base, base + '.js', base + '.json', base + '/index.js']) {
      if (file(candidate)) return candidate;
    }
    if (file(base + '/package.json')) {
      const main = JSON.parse(__pumpkin.read(base + '/package.json')).main || 'index.js';
      return resolve(base, './' + main);
    }
    return null;
  }
  function load(path) {
    if (cache[path]) return cache[path].exports;
    const module = { exports: {} };
    cache[path] = module;
    if (path.endsWith('.json')) {
      module.exports = JSON.parse(__pumpkin.read(path));
      return module.exports;
    }
    const dir = path.slice(0, path.lastIndexOf('/'));
    const body = __pumpkin.compile('(function (exports, require, module, __filename, __dirname) {' + __pumpkin.read(path) + '\n})', path);
    body(module.exports, (name) => {
      const found = resolve(dir, name);
      if (found === null) throw new Error("Cannot find module '" + name + "' from " + dir);
      return load(found);
    }, module, path, dir);
    return module.exports;
  }
  globalThis.require = (name) => {
    const found = resolve(root, name);
    if (found === null) throw new Error("Cannot find module '" + name + "'");
    return load(found);
  };
  globalThis.global = globalThis;
})"#;

impl Script {
    fn new(options: &Options) -> Option<Arc<Self>> {
        let runtime = Runtime::new().ok()?;
        runtime.set_max_stack_size(64 << 20);
        let context = Context::full(&runtime).ok()?;
        let root = std::env::current_dir().ok()?.join(&options.root);
        let root = root.to_string_lossy().into_owned();
        let ready = context.with(|ctx| -> rquickjs::Result<()> {
            let pumpkin = JsObject::new(ctx.clone())?;
            pumpkin.set("read", Function::new(ctx.clone(), |path: String| std::fs::read_to_string(path).unwrap_or_default())?)?;
            pumpkin.set("exists", Function::new(ctx.clone(), |path: String| std::path::Path::new(&path).exists())?)?;
            pumpkin.set("isFile", Function::new(ctx.clone(), |path: String| std::path::Path::new(&path).is_file())?)?;
            pumpkin.set("normalize", Function::new(ctx.clone(), normalize)?)?;
            pumpkin.set("compile", Function::new(ctx.clone(), compile)?)?;
            ctx.globals().set("__pumpkin", pumpkin)?;
            let replacements = JsObject::new(ctx.clone())?;
            for (module, replacement) in &options.replacements {
                replacements.set(module.as_str(), replacement.as_str())?;
            }
            let prelude: Function<'_> = ctx.eval(PRELUDE)?;
            prelude.call::<_, ()>((root.as_str(), replacements))
        });
        if let Err(error) = ready {
            warn_js("arranque del contexto", &format!("{error}"));
            return None;
        }
        Some(Arc::new(Self { runtime, context }))
    }

    /// Runs `body` in the context: the one a script is running in on this thread, else the
    /// context's own, then its pending jobs.
    fn run<R>(&self, body: impl FnOnce(&Ctx<'_>) -> Option<R>) -> Option<R> {
        if let Some(ctx) = RUNNING.with(|running| running.borrow().clone()) {
            return body(&ctx);
        }
        let result = self.context.with(|ctx| {
            // SAFETY: the context outlives the call, which clears it before it returns.
            let running = unsafe { std::mem::transmute::<Ctx<'_>, Ctx<'static>>(ctx.clone()) };
            RUNNING.with(|current| *current.borrow_mut() = Some(running));
            let result = body(&ctx);
            RUNNING.with(|current| current.borrow_mut().take());
            result
        });
        while self.runtime.is_job_pending() {
            if self.runtime.execute_pending_job().is_err() {
                warn_js("tarea pendiente", "una promesa falló");
                break;
            }
        }
        result
    }
}

/// A module's source as a function, in the global scope as GraalJS compiles it.
fn compile<'js>(ctx: Ctx<'js>, source: String, _name: String) -> rquickjs::Result<Value<'js>> {
    ctx.eval_with_options(source, global_script())
}

fn global_script() -> EvalOptions {
    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = false;
    options
}

/// A path with `.` and `..` resolved, absolute.
fn normalize(path: String) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

fn warn_js(what: &str, error: &str) {
    super::warn(&format!("JavaScript ({what}): {error}"));
}

/// The pending exception of `ctx` as text: message and stack.
fn exception(ctx: &Ctx<'_>) -> String {
    let caught = ctx.catch();
    caught.as_exception().map_or_else(
        || format!("{caught:?}"),
        |error| format!("{} {}", error.message().unwrap_or_default(), error.stack().unwrap_or_default()),
    )
}

fn keep<'js>(script: &Arc<Script>, ctx: &Ctx<'js>, value: Value<'js>) -> i64 {
    // SAFETY: a persistent value only outlives its context's borrow, not the context.
    let saved = Persistent::save(ctx, value);
    let saved = unsafe { std::mem::transmute::<Persistent<Value<'_>>, Persistent<Value<'static>>>(saved) };
    add(Object::Polyglot(Polyglot::Value(script.clone(), Arc::new(saved))))
}

fn restore<'js>(ctx: &Ctx<'js>, saved: &Persistent<Value<'static>>) -> Option<Value<'js>> {
    saved.clone().restore(ctx).ok()
}

/// A Java value of the module for the script: a string, an array of them, a number, or one of
/// the module's objects with its exported methods.
fn to_js<'js>(ctx: &Ctx<'js>, word: i64) -> Option<Value<'js>> {
    if word == 0 {
        return Some(Value::new_null(ctx.clone()));
    }
    if let Some(text) = read_string(word) {
        return rquickjs::String::from_str(ctx.clone(), &text).ok().map(rquickjs::String::into_value);
    }
    if let Some(Object::Polyglot(Polyglot::Value(_, saved))) = argument(word) {
        return restore(ctx, &saved);
    }
    if is_array(word)
        && let Some(elements) = read_array(word)
    {
        let array = rquickjs::Array::new(ctx.clone()).ok()?;
        for (index, element) in elements.into_iter().enumerate() {
            array.set(index, to_js(ctx, element)?).ok()?;
        }
        return Some(array.into_value());
    }
    let module = MODULE.get()?;
    let (class, _) = module.class_of(word)?;
    let object = JsObject::new(ctx.clone()).ok()?;
    for (name, descriptor) in module.methods_of(class) {
        let (class, method) = (class.to_owned(), name.clone());
        let call = Function::new(ctx.clone(), move |ctx: Ctx<'js>, arguments: Rest<Value<'js>>| {
            call_module(&ctx, word, &class, &method, &descriptor, &arguments.0)
        })
        .ok()?;
        object.set(name.as_str(), call).ok()?;
    }
    Some(object.into_value())
}

/// A script's call of an exported method of the module's object `this`: strings and numbers
/// in, a string, a number or nothing out.
fn call_module<'js>(
    ctx: &Ctx<'js>,
    this: i64,
    class: &str,
    name: &str,
    descriptor: &str,
    arguments: &[Value<'js>],
) -> rquickjs::Result<Value<'js>> {
    let mut words = vec![this];
    for argument in arguments {
        words.push(if let Some(text) = argument.as_string() {
            string(&text.to_string()?)
        } else if let Some(number) = argument.as_int() {
            i64::from(number)
        } else if let Some(flag) = argument.as_bool() {
            i64::from(flag)
        } else {
            0
        });
    }
    let module = MODULE.get().ok_or(rquickjs::Error::Unknown)?;
    // SAFETY: the context is this call's, which ends before the slot returns.
    let running = unsafe { std::mem::transmute::<Ctx<'js>, Ctx<'static>>(ctx.clone()) };
    let previous = RUNNING.with(|current| current.replace(Some(running)));
    let outcome = module.call(class, name, descriptor, &words);
    RUNNING.with(|current| *current.borrow_mut() = previous);
    match outcome {
        Ok((0, result)) if descriptor.ends_with(")Ljava/lang/String;") => {
            let text = read_string(result).unwrap_or_default();
            rquickjs::String::from_str(ctx.clone(), &text).map(rquickjs::String::into_value)
        }
        Ok((0, _)) => Ok(Value::new_undefined(ctx.clone())),
        Ok((status, _)) => Err(rquickjs::Exception::throw_message(ctx, &format!("{class}.{name}: estado {status}"))),
        Err(error) => Err(rquickjs::Exception::throw_message(ctx, &format!("{class}.{name}: {error}"))),
    }
}

/// The slots of `org/graalvm/polyglot/*`. `None` leaves a slot unserved.
pub(super) fn serve(class: &str, name: &str, this: Option<&Object>, arguments: &[i64]) -> Option<i64> {
    let polyglot = match this {
        Some(Object::Polyglot(polyglot)) => Some(polyglot),
        _ => None,
    };
    Some(match (class, name, polyglot) {
        ("HostAccess" | "PolyglotAccess", "static.EXPLICIT" | "static.ALL" | "static.NONE", _)
        | ("HostAccess", "newBuilder", _)
        | ("HostAccess$Builder", _, Some(Polyglot::Access)) => add(Object::Polyglot(Polyglot::Access)),
        ("FileSystem", "newDefaultFileSystem", _) => add(Object::Polyglot(Polyglot::FileSystem)),
        ("Context", "newBuilder", _) => {
            let languages = read_array(*arguments.first()?)?;
            if !languages.into_iter().filter_map(read_string).any(|language| language == "js") {
                return None;
            }
            add(Object::Polyglot(Polyglot::Builder(Arc::default())))
        }
        ("Context$Builder", "option", Some(Polyglot::Builder(options))) => {
            let (key, value) = (read_string(arguments[0])?, read_string(arguments[1])?);
            let mut options = options.lock().unwrap_or_else(PoisonError::into_inner);
            match key.as_str() {
                "js.commonjs-require-cwd" => options.root = value,
                "js.commonjs-core-modules-replacements" => {
                    options.replacements = value
                        .split(',')
                        .filter_map(|pair| pair.split_once(':'))
                        .map(|(module, replacement)| (module.to_owned(), replacement.to_owned()))
                        .collect();
                }
                _ => {}
            }
            add(Object::Polyglot(polyglot?.clone()))
        }
        ("Context$Builder", "build", Some(Polyglot::Builder(options))) => {
            let script = Script::new(&options.lock().unwrap_or_else(PoisonError::into_inner))?;
            add(Object::Polyglot(Polyglot::Context(script)))
        }
        // The rest of the builder: access, threads, I/O and logging, which the server fixes.
        ("Context$Builder", _, Some(Polyglot::Builder(_))) => add(Object::Polyglot(polyglot?.clone())),
        ("Context", "eval", Some(Polyglot::Context(script))) => {
            let source = read_string(*arguments.get(1)?)?;
            script.run(|ctx| match ctx.eval_with_options::<Value<'_>, _>(source, global_script()) {
                Ok(value) => Some(keep(script, ctx, value)),
                Err(_) => {
                    warn_js("eval", &exception(ctx));
                    None
                }
            })?
        }
        ("Context", "getBindings", Some(Polyglot::Context(script))) => {
            script.run(|ctx| Some(keep(script, ctx, ctx.globals().into_value())))?
        }
        ("Context", "close", Some(Polyglot::Context(_))) => 0,
        ("Value", "getMember", Some(Polyglot::Value(script, saved))) => {
            let member = read_string(arguments[0])?;
            script.run(|ctx| {
                let object = restore(ctx, saved)?.into_object()?;
                let value: Value<'_> = object.get(member.as_str()).ok()?;
                Some(keep(script, ctx, value))
            })?
        }
        ("Value", "execute", Some(Polyglot::Value(script, saved))) => {
            let words = read_array(arguments[0])?;
            script.run(|ctx| {
                let function = restore(ctx, saved)?.into_function()?;
                let mut values = Vec::new();
                for word in &words {
                    values.push(to_js(ctx, *word)?);
                }
                match function.call::<_, Value<'_>>((This(Value::new_undefined(ctx.clone())), Rest(values))) {
                    Ok(value) => Some(keep(script, ctx, value)),
                    Err(_) => {
                        warn_js("execute", &exception(ctx));
                        None
                    }
                }
            })?
        }
        ("Value", "asString", Some(Polyglot::Value(script, saved))) => script.run(|ctx| {
            let text = restore(ctx, saved)?.as_string()?.to_string().ok()?;
            Some(string(&text))
        })?,
        ("Value", "isNull", Some(Polyglot::Value(script, saved))) => {
            script.run(|ctx| { let value = restore(ctx, saved)?; Some(i64::from(value.is_null() || value.is_undefined())) })?
        }
        (
            "Context" | "Context$Builder" | "Value" | "HostAccess" | "HostAccess$Builder" | "PolyglotAccess"
            | "FileSystem",
            "instanceof",
            _,
        ) => i64::from(matches!(
            (class, polyglot),
            ("Context", Some(Polyglot::Context(_)))
                | ("Context$Builder", Some(Polyglot::Builder(_)))
                | ("Value", Some(Polyglot::Value(..)))
                | ("HostAccess" | "HostAccess$Builder" | "PolyglotAccess", Some(Polyglot::Access))
                | ("FileSystem", Some(Polyglot::FileSystem))
        )),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_commonjs_modules_from_the_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("lib/node_modules/path-browserify")).unwrap();
        std::fs::write(root.path().join("lib/a.js"), "exports.twice = (x) => require('./b').plus(x, x);").unwrap();
        std::fs::write(root.path().join("lib/b.js"), "exports.plus = (x, y) => x + y + require('path').sep.length;").unwrap();
        std::fs::write(root.path().join("lib/node_modules/path-browserify/package.json"), r#"{"main":"main.js"}"#).unwrap();
        std::fs::write(root.path().join("lib/node_modules/path-browserify/main.js"), "exports.sep = '/';").unwrap();
        let options = Options {
            root: root.path().join("lib").to_string_lossy().into_owned(),
            replacements: vec![("path".to_owned(), "path-browserify".to_owned())],
        };
        let script = Script::new(&options).unwrap();
        let result = script.run(|ctx| {
            ctx.eval::<i32, _>("(async () => {})(); require('./a').twice(20)").ok()
        });
        assert_eq!(result, Some(41));
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let output = arguments.next().ok_or("missing fixture output directory")?;
    let build = arguments.next().ok_or("missing guest build directory")?;
    pumpkin_wasm_host::fixture_preparation::prepare(output.as_ref(), build.as_ref()).await
}

use std::env;

pub fn get_args() -> Vec<String> {
    let args: Vec<String> = env::args().skip(1).collect();

    if args.is_empty() {
        eprintln!("Укажи видео");
        std::process::exit(1);
    }

    args
}

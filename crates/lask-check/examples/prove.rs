use lask_check::{
    elaborate::elaborate,
    loader::{Files, load},
    prove::prove_refinements,
    resolve::resolve_program,
};
fn main() {
    std::thread::Builder::new()
        .stack_size(1 << 28)
        .spawn(|| {
            for p in std::env::args().skip(1) {
                let r = load(&Files, &p).and_then(|prog| {
                    let (e, s) = resolve_program(&prog);
                    if !e.is_empty() {
                        return Err(e);
                    }
                    elaborate(&prog, &s)
                });
                match r {
                    Err(ds) => {
                        for d in ds {
                            println!("{p}: {} {}", d.code, d.span)
                        }
                    }
                    Ok(c) => {
                        let (a, b) = prove_refinements(&c);
                        for d in a {
                            println!("{p}: {} {} {}", d.code, d.span, d.message)
                        }
                        for d in b {
                            println!("{p}: {} {} {}", d.code, d.span, d.message)
                        }
                    }
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

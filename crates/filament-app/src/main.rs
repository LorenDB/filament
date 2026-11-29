/// Sample inbox, for screenshots and UI work. Live mail is unchanged.
fn demo_requested() -> bool {
    std::env::args().skip(1).any(|arg| arg == "--demo")
}

fn main() {
    filament_app::run_desktop(
        demo_requested(),
        filament_app::Launch::from_args(std::env::args().skip(1)),
    );
}

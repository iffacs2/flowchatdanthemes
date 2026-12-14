fn main() {
    for path in [
        "ui/app.slint",
        "ui/theme.slint",
        "ui/icons.slint",
        "ui/top_panel.slint",
        "ui/launcher.slint",
        "ui/file_browser.slint",
        "ui/context_menu.slint",
        "ui/agent_dock.slint",
        "ui/agent_chat.slint",
        "ui/components/menu-tree.slint",
        "ui/components/spatial-scene.slint",
        "ui/components/spatial-search-bar.slint",
        "ui/components/top-bar.slint",
        "ui/components/agent-panel.slint",
        "ui/components/presentation-popup.slint",
        "assets/spatial-theme/scene-backdrop.jpeg",
        "assets/spatial-theme/scene-grid.png",
        "assets/spatial-theme/scene-terrace.png",
        "assets/spatial-theme/scene-hill-left.png",
        "assets/spatial-theme/scene-hill-right.png",
        "assets/spatial-theme/scene-mound.png",
        "assets/spatial-theme/scene-cubes-left.png",
        "assets/spatial-theme/scene-cubes-right.png",
        "assets/spatial-theme/scene-pads-right.png",
        "assets/spatial-theme/scene-trails.png",
        "assets/spatial-theme/menu-tree.png",
        "assets/spatial-theme/btn-1-vocal.png",
        "assets/spatial-theme/btn-2-steam-split.png",
        "assets/spatial-theme/btn-3-suno5s.png",
        "assets/spatial-theme/btn-4-title-gen.png",
        "assets/spatial-theme/btn-5-bg-remove.png",
        "assets/spatial-theme/btn-6-yt-cover.png",
        "assets/spatial-theme/btn-7-4k-render.png",
        "assets/spatial-theme/btn-8-track-split.png",
        "assets/spatial-theme/search-left.png",
        "assets/spatial-theme/search-hotkey.png",
        "assets/spatial-theme/orb-fluid.png",
        "assets/spatial-theme/agent-title.png",
        "assets/spatial-theme/agent-input-frame.png",
        "../../icons/screenshot-camera.png",
        "assets/wallpaper-2560x1440.png",
        "assets/wallpaper-2560x1440.svg",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }

    let debug_info = std::env::var("PROFILE").is_ok_and(|profile| profile != "release");
    let config = slint_build::CompilerConfiguration::new().with_debug_info(debug_info);
    slint_build::compile_with_config("ui/app.slint", config).expect("failed to compile Slint UI");
}

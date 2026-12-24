fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).unwrap();
    // The icon and name Windows shows. Does nothing for other systems.
    embed_resource::compile("packaging/windows/app.rc", embed_resource::NONE).manifest_optional().unwrap();
}

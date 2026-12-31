fn main() {
    println!("cargo:rerun-if-changed=assets/nccfetch.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/nccfetch.ico");
        resource.set("ProductName", "NCCFetch");
        resource.set("FileDescription", "NCCFetch Download Manager");
        resource.compile().expect("embed NCCFetch Windows icon");
    }
}

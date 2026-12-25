//! Gives the program its icon, which Windows also shows for the window and in the tray.

fn main() {
    println!("cargo::rerun-if-changed=assets/icon.ico");
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("assets/icon.ico");
    resource.set("FileDescription", "CastNoah");
    if let Err(e) = resource.compile() {
        println!("cargo::error=cannot add the icon: {e}");
    }
}

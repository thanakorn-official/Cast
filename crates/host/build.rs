//! Gives the program its icon, which Windows also shows for the window and in the tray.

fn main() {
    println!("cargo::rerun-if-changed=assets/icon.ico");
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("assets/icon.ico");
    // Who made it, for Windows to show and for a copy under another name to carry along.
    resource.set("FileDescription", "Cast");
    resource.set("ProductName", "Cast");
    resource.set("CompanyName", "Thanakorn Ruenayu");
    resource.set(
        "LegalCopyright",
        "© 2026 Thanakorn Ruenayu (github.com/thanakorn-official)",
    );
    if let Err(e) = resource.compile() {
        println!("cargo::error=cannot add the icon: {e}");
    }
}

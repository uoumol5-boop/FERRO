fn main() {
    slint_build::compile("ui/main.slint").expect("the window should compile");

    // Recovery systems may come without this library. Ferro then draws in another way, but
    // only opens if Windows does not look for the library before it starts.
    println!("cargo::rustc-link-arg-bins=/DELAYLOAD:opengl32.dll");
    println!("cargo::rustc-link-arg-bins=delayimp.lib");

    println!("cargo::rerun-if-changed=../../brand/ferro.ico");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../brand/ferro.ico")
        .set("ProductName", "Ferro")
        .set("FileDescription", "Ferro")
        .set("LegalCopyright", "© 2027 Murtadha H.")
        .set("OriginalFilename", "Ferro.exe");
    resource.compile().expect("the icon should be added");
}

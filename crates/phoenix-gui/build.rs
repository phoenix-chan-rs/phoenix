fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=assets/phoenix.rc");
        println!("cargo:rerun-if-changed=assets/phoenix.manifest");
        println!("cargo:rerun-if-changed=assets/icon.ico");
        embed_resource::compile("assets/phoenix.rc", embed_resource::NONE)
            .manifest_required()
            .expect("failed to compile Windows resource file assets/phoenix.rc");
    }
}

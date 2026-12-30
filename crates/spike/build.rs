fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=resources/probe.manifest");
    println!("cargo::rerun-if-changed=resources/probe.rc");
    embed_resource::compile("resources/probe.rc", embed_resource::ParamsIncludeDirs(["resources"]))
        .manifest_required()
        .unwrap();
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A protoc of our own, so that building needs nothing installed.
    let protoc = protoc_bin_vendored::protoc_bin_path()?;
    // SAFETY: a build script is one thread, and nothing else reads the environment here.
    unsafe { std::env::set_var("PROTOC", protoc) };
    tonic_prost_build::configure()
        .build_client(false)
        .type_attribute(
            "cut.v1.Book",
            "#[derive(serde::Serialize, serde::Deserialize)]",
        )
        .type_attribute(
            "cut.v1.Edge",
            "#[derive(serde::Serialize, serde::Deserialize)]",
        )
        .type_attribute(
            "cut.v1.RelayStats",
            "#[derive(serde::Serialize, serde::Deserialize)]",
        )
        .compile_protos(&["proto/guest.proto", "proto/cut.proto"], &["proto"])?;
    Ok(())
}

//! Build script: embed the application manifest (common controls v6 is required
//! by native-windows-gui, otherwise the exe fails to load with
//! STATUS_ENTRYPOINT_NOT_FOUND).

fn main() {
    #[cfg(windows)]
    {
        embed_resource::compile("endermc.rc", embed_resource::NONE)
            .manifest_required()
            .expect("无法嵌入 endermc.exe.manifest");
    }
}

fn main() {
    slint_build::compile(".").expect("The slint files compile");
    merc_tools::build::embed_icon_from(merc_tools::build::LTSGRAPH_ICON);
}

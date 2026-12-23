fn main() {
    #[cfg(feature = "pym")]
    pyo3_build_config::add_python_framework_link_args();
}

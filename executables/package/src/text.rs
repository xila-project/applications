/// The fixed parts of the messages that `format!` completes, for a program that must
/// recognize a problem. A constant would be one more argument of each `format!`, in
/// flash memory. A literal costs nothing.
macro_rules! text {
    (too_large) => {
        "response larger than "
    };
    (redirect) => {
        "refusing the redirect "
    };
    (status) => {
        "HTTP "
    };
    (not_found) => {
        "not found: "
    };
    (targets) => {
        "package not supported: it targets "
    };
    (requires) => {
        "package not supported: it requires Xila "
    };
    (archive_rejected) => {
        "package rejected: "
    };
    (not_supported) => {
        "package not supported: it "
    };
    (interrupted) => {
        "cannot recover the interrupted package operation: "
    };
    (registry_file) => {
        "cannot find the registry file "
    };
    (create) => {
        "cannot create "
    };
    (write) => {
        "cannot write "
    };
    (rejected) => {
        " rejected: "
    };
    (no_match) => {
        " not found for "
    };
    (installed_from) => {
        " was installed from "
    };
    (several_with_address) => {
        "several repositories have the address "
    };
    (none_with_address) => {
        "no repository has the address "
    };
    (services) => {
        "the package has services that start at each boot without a login"
    };
    (code_store_full) => {
        "the code store has too little contiguous space or no free entry"
    };
}

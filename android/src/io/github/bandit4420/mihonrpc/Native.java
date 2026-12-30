package io.github.bandit4420.mihonrpc;

/** The Rust core. See android/native/src/lib.rs. */
final class Native {
    static {
        System.loadLibrary("mihon_rpc_android");
    }

    static native void configure(String dir, String clientId, boolean blockNsfw);

    static native void onScreen(String[] texts, String[] descs);

    static native void onPause();

    static native void onClose();

    static native String status();

    static native String beginLogin(String dir, String clientId);

    static native void finishLogin(String redirectedUrl);

    private Native() {}
}

package io.lanprojects.phone;

/**
 * JNI bridge to the Rust core (rust/lan-core → liblan_core.so).
 *
 * The whole backend — UDP discovery, encrypted TCP transfer, localhost HTTP
 * server with the web UI/API — lives in Rust. This class only starts/stops the
 * daemon for the single Activity.
 */
public final class RustEngine {

    static {
        System.loadLibrary("lan_core");
    }

    private RustEngine() {
    }

    /** Start the daemon (engine + localhost web UI/API). Returns a handle, or 0 on failure. */
    public static native long nativeStartUi(String deviceName, String saveDir, int tcpPort, int uiPort, long deviceScore);

    public static native void nativeStopUi(long handle);

    /** Recreate the UDP discovery socket on the process's current network. */
    public static native void nativeRebindDiscovery(long handle);

    /** Send from an already-open fd; takes ownership of fd and returns JSON. */
    public static native String nativeSendFd(long handle, String host, int port, int fd, String name, long size, String peer, String sourceRef);
}

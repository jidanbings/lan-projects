package io.lanprojects.phone;

import android.app.Activity;
import android.Manifest;
import android.content.ContentValues;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.graphics.Insets;
import android.net.Uri;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.net.wifi.WifiConfiguration;
import android.net.wifi.WifiManager;
import android.net.wifi.WifiNetworkSpecifier;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.Bundle;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.provider.MediaStore;
import android.provider.DocumentsContract;
import android.provider.Settings;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.webkit.ValueCallback;
import android.webkit.JavascriptInterface;
import android.webkit.WebChromeClient;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.net.InetAddress;
import java.net.Inet4Address;
import java.net.NetworkInterface;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.Set;

import org.json.JSONArray;
import org.json.JSONObject;

/**
 * The whole app: one screen that starts the native Rust daemon and shows the
 * web UI it serves on http://127.0.0.1:37100/.
 *
 * The same Rust daemon and the same web UI run on Windows via lanp.exe, so
 * phone / computer / web are literally the same client code talking to the
 * same native core.
 */
public class MainActivity extends Activity {

    private static final String TAG = "LanProjects";
    private static final int TCP_PORT = 47900;
    private static final int UI_PORT = 37100;
    private static final int REQ_FILE = 1001;
    private static final int REQ_TREE = 1002;
    private static final String PREFS = "lanp_settings";
    private static final String KEY_TREE = "save_tree_uri";
    private static final String KEY_TREE_LABEL = "save_tree_label";

    private WebView webView;
    private long daemon = 0;
    // One daemon per app process: activities may be recreated (rotation, back
    // then reopen, returning from system pickers) while the sockets must stay
    // bound. Reusing this handle avoids "端口 37100 / 47900 被占用" completely.
    private static long sharedDaemon = 0;
    // Process-wide: a hotspot must survive Activity recreation (rotation, going
    // to the system file picker, returning from the system WiFi dialog, ...).
    // Closing it in onDestroy killed the other phone's connection ~seconds after
    // it joined ("connected but could never send").
    private static WifiManager.LocalOnlyHotspotReservation hotspotReservation;
    private static boolean hotspotStarting = false;
    private static WifiManager.MulticastLock discoveryMulticastLock = null;
    private static MainActivity currentInstance = null;
    // WifiNetworkSpecifier (and our LocalOnlyHotspot AP) is an app-private
    // network: it is NOT the system default route, so HTTP and the Rust
    // discovery socket keep using old WiFi / mobile data unless the process
    // is explicitly bound to it.
    private static volatile Network boundHotspotNetwork = null;
    private static volatile boolean hotspotBindInProgress = false;
    private static ConnectivityManager.NetworkCallback joinedNetworkCallback = null;
    private static volatile boolean updatePaused = false;
    private static volatile HttpURLConnection updateConnection = null;
    private static final java.util.concurrent.atomic.AtomicLong networkBindGeneration =
            new java.util.concurrent.atomic.AtomicLong(0);
    private String wifiIpBeforeHotspot = "";
    private ValueCallback<Uri[]> pendingFiles;
    // The content URI returned by the most recent system file picker choice.
    // sendPickedFile() can then hand its fd straight to the Rust engine instead
    // of making WebView upload the whole file to the localhost daemon.
    private volatile Uri lastPickedUri;
    private volatile boolean publishing = false;
    private Thread publisherThread;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        Window window = getWindow();
        window.setStatusBarColor(Color.rgb(231, 238, 255));
        window.setNavigationBarColor(Color.rgb(231, 238, 255));

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.rgb(231, 238, 255));

        // targetSdk 35 enforces edge-to-edge on Android 15+; pad the content by
        // the system bars there so the page's header is not under the status bar.
        if (Build.VERSION.SDK_INT >= 35) {
            root.setOnApplyWindowInsetsListener((v, insets) -> {
                Insets bars = insets.getInsets(WindowInsets.Type.systemBars());
                v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                return insets;
            });
        }
        setContentView(root);
        currentInstance = this;
        acquireDiscoveryMulticastLock();

        // Android 9 only: public Downloads needs the legacy storage permission.
        // Android 10+ writes received files into public Downloads through
        // MediaStore, which requires NO storage permission at all.
        if (Build.VERSION.SDK_INT == 28
                && checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE)
                != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[]{Manifest.permission.WRITE_EXTERNAL_STORAGE}, 100);
        }
        if (Build.VERSION.SDK_INT >= 29
                && checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[]{Manifest.permission.ACCESS_FINE_LOCATION}, 101);
        }
        if (Build.VERSION.SDK_INT >= 33
                && checkSelfPermission(Manifest.permission.NEARBY_WIFI_DEVICES) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[]{Manifest.permission.NEARBY_WIFI_DEVICES}, 102);
        }

        String model = Build.MODEL == null || Build.MODEL.trim().isEmpty() ? "Android 设备" : Build.MODEL;
        File saveDir = new File(getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "Shared");
        if (sharedDaemon == 0) {
            try {
                sharedDaemon = RustEngine.nativeStartUi(model, saveDir.getAbsolutePath(), TCP_PORT, UI_PORT, deviceScore());
            } catch (Throwable t) {
                Log.e(TAG, "Rust daemon start failed", t);
                sharedDaemon = 0;
            }
        }
        daemon = sharedDaemon;
        if (daemon == 0) {
            TextView tv = new TextView(this);
            tv.setText("lan-projects 启动失败\n\nRust 内核无法启动（端口 " + UI_PORT + " / " + TCP_PORT
                    + " 可能被占用）。\n请关闭其他正在运行的 lan-projects 后重新打开。");
            tv.setTextColor(0xFF263238);
            tv.setTextSize(15f);
            tv.setGravity(Gravity.CENTER);
            tv.setPadding(48, 48, 48, 48);
            Button retry = new Button(this);
            retry.setText("重试");
            retry.setOnClickListener(v -> recreate());
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);
            box.setGravity(Gravity.CENTER);
            box.addView(tv, new LinearLayout.LayoutParams(-1, -2));
            box.addView(retry, new LinearLayout.LayoutParams(-2, -2));
            root.addView(box, new FrameLayout.LayoutParams(-1, -1));
            return;
        }

        webView = new WebView(this);
        webView.setBackgroundColor(Color.rgb(231, 238, 255));
        WebSettings s = webView.getSettings();
        s.setJavaScriptEnabled(true);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        s.setCacheMode(WebSettings.LOAD_NO_CACHE);
        webView.addJavascriptInterface(new LanApp(), "LanApp");
        webView.setWebViewClient(new WebViewClient() {
            @SuppressWarnings("deprecation")
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, String url) {
                return handleNavigation(url);
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView view, android.webkit.WebResourceRequest request) {
                return handleNavigation(request.getUrl().toString());
            }
        });
        webView.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback,
                                             FileChooserParams params) {
                if (pendingFiles != null) pendingFiles.onReceiveValue(null);
                pendingFiles = callback;
                lastPickedUri = null;
                try {
                    Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                    intent.addCategory(Intent.CATEGORY_OPENABLE);
                    intent.setType("*/*");
                    intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
                    startActivityForResult(intent, REQ_FILE);
                } catch (Exception e) {
                    pendingFiles = null;
                    callback.onReceiveValue(null);
                    return false;
                }
                return true;
            }
        });
        root.addView(webView, new FrameLayout.LayoutParams(-1, -1));
        webView.loadUrl("http://127.0.0.1:" + UI_PORT + "/");
        startPublisher();
    }

    /**
     * Keep the WebView on the local daemon origin only. Any other http(s) link
     * opens in the system browser; everything else is blocked. This prevents
     * accidentally navigating the app's UI to a LAN guest URL (e.g. tapping a
     * displayed URL) and losing the local page.
     */
    private boolean handleNavigation(String url) {
        if (url == null) return true;
        if (url.startsWith("http://127.0.0.1:" + UI_PORT + "/") || url.equals("http://127.0.0.1:" + UI_PORT)) {
            return false; // local page: load inside the app
        }
        if (url.startsWith("http://") || url.startsWith("https://")) {
            try {
                startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
            } catch (Exception ignored) {}
        }
        return true;
    }

    /**
     * The daemon receives files into the app's own external directory
     * (no permission needed). This watcher publishes finished files into the
     * public「下载」directory: MediaStore Downloads on Android 10+ (no storage
     * permission needed, app-owned entry), direct write on Android 9 (with the
     * legacy permission). It polls the local daemon state once per second.
     */
    private void startPublisher() {
        publishing = true;
        publisherThread = new Thread(() -> {
            SharedPreferences pubPrefs = getSharedPreferences("lanp_published", MODE_PRIVATE);
            Set<String> done = new HashSet<>(pubPrefs.getStringSet("paths", new HashSet<String>()));
            while (publishing) {
                HttpURLConnection conn = null;
                try {
                    conn = (HttpURLConnection) new URL("http://127.0.0.1:" + UI_PORT + "/api/state").openConnection();
                    conn.setConnectTimeout(800);
                    conn.setReadTimeout(1500);
                    if (conn.getResponseCode() == 200) {
                        java.io.ByteArrayOutputStream bos = new java.io.ByteArrayOutputStream();
                        try (InputStream in = conn.getInputStream()) {
                            byte[] buf = new byte[8192];
                            int n;
                            while ((n = in.read(buf)) != -1) bos.write(buf, 0, n);
                        }
                        JSONObject state = new JSONObject(new String(bos.toByteArray(), StandardCharsets.UTF_8));
                        JSONArray received = state.optJSONArray("received");
                        if (received != null) {
                            for (int i = 0; i < received.length(); i++) {
                                JSONObject r = received.optJSONObject(i);
                                if (r == null || !r.optBoolean("ok")) continue;
                                String path = r.optString("path", "");
                                if (path.isEmpty() || done.contains(path)) continue;
                                done.add(path);
                                pubPrefs.edit().putStringSet("paths", new HashSet<>(done)).apply();
                                publishReceived(new File(path), r.optString("name", "lan-projects-file"));
                            }
                        }
                    }
                } catch (Exception ignored) {
                } finally {
                    if (conn != null) conn.disconnect();
                }
                try { Thread.sleep(800); } catch (InterruptedException e) { break; }
            }
        }, "lan-publisher");
        publisherThread.setDaemon(true);
        publisherThread.start();
    }

    private void publishReceived(File src, String rawName) {
        if (!src.exists()) return;
        String name = rawName == null ? "lan-projects-file" : rawName.replaceAll("[\\\\/:*?\"<>|]", "_");
        if (name.trim().isEmpty()) name = "lan-projects-file";
        String tree = getSharedPreferences(PREFS, MODE_PRIVATE).getString(KEY_TREE, null);
        if (tree != null && publishToTree(Uri.parse(tree), src, name)) return;
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                ContentValues cv = new ContentValues();
                cv.put(MediaStore.Downloads.DISPLAY_NAME, name);
                cv.put(MediaStore.Downloads.MIME_TYPE, mimeOf(name));
                cv.put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/lan-projects");
                cv.put(MediaStore.Downloads.IS_PENDING, 1);
                Uri uri = getContentResolver().insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, cv);
                if (uri == null) return;
                try (InputStream in = new FileInputStream(src);
                     OutputStream out = getContentResolver().openOutputStream(uri)) {
                    if (out == null) throw new IllegalStateException("no output stream");
                    copy(in, out);
                }
                ContentValues doneCv = new ContentValues();
                doneCv.put(MediaStore.Downloads.IS_PENDING, 0);
                getContentResolver().update(uri, doneCv, null, null);
                // Keep the app-private copy: the in-app preview / "open with" uses
                // it through the daemon's /api/file and OpenProvider.
            } else {
                if (checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) != PackageManager.PERMISSION_GRANTED) {
                    return; // Android 9 without permission: file stays in app-specific dir
                }
                File dir = new File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "lan-projects");
                if (!dir.exists()) dir.mkdirs();
                File dest = new File(dir, name);
                try (InputStream in = new FileInputStream(src); OutputStream out = new FileOutputStream(dest)) {
                    copy(in, out);
                }
                // Keep the app-private copy for in-app preview.
            }
        } catch (Exception e) {
            Log.w(TAG, "publish received file failed: " + name, e);
        }
    }

    /** Copy a received file into the user-chosen SAF folder. Returns false on failure. */
    private boolean publishToTree(Uri treeUri, File src, String name) {
        try {
            Uri parent = DocumentsContract.buildDocumentUriUsingTree(treeUri, DocumentsContract.getTreeDocumentId(treeUri));
            Uri doc = DocumentsContract.createDocument(getContentResolver(), parent, mimeOf(name), name);
            if (doc == null) return false;
            try (InputStream in = new FileInputStream(src); OutputStream out = getContentResolver().openOutputStream(doc)) {
                if (out == null) return false;
                copy(in, out);
            }
            return true;
        } catch (Exception e) {
            Log.w(TAG, "publish to custom folder failed: " + name, e);
            return false;
        }
    }

    /** Save-location state as a JSON string for the settings UI. */
    private String saveLocationJson() {
        try {
            SharedPreferences sp = getSharedPreferences(PREFS, MODE_PRIVATE);
            String tree = sp.getString(KEY_TREE, null);
            JSONObject o = new JSONObject();
            if (tree != null) {
                o.put("mode", "custom");
                o.put("label", sp.getString(KEY_TREE_LABEL, "已选文件夹"));
            } else {
                o.put("mode", "downloads");
                o.put("label", "下载 / lan-projects");
            }
            return o.toString();
        } catch (Exception e) {
            return "{\"mode\":\"downloads\",\"label\":\"下载 / lan-projects\"}";
        }
    }

    private static void copy(InputStream in, OutputStream out) throws Exception {
        byte[] buf = new byte[256 * 1024];
        int n;
        while ((n = in.read(buf)) != -1) out.write(buf, 0, n);
    }

    private static String mimeOf(String name) {
        String lower = name.toLowerCase();
        if (lower.endsWith(".mp4")) return "video/mp4";
        if (lower.endsWith(".jpg") || lower.endsWith(".jpeg")) return "image/jpeg";
        if (lower.endsWith(".png")) return "image/png";
        if (lower.endsWith(".pdf")) return "application/pdf";
        if (lower.endsWith(".txt")) return "text/plain";
        if (lower.endsWith(".zip")) return "application/zip";
        return "application/octet-stream";
    }

    // ------------------------------------------------------------ Settings / update

    private static final String GITHUB_API =
            "https://api.github.com/repos/jidanbings/lan-projects/releases/latest";
    private static final String[] DOWNLOAD_MIRRORS = new String[]{
            "https://gh-proxy.com/",
            "https://gh-proxy.org/"
    };

    private void pushJs(String js) {
        MainActivity a = currentInstance;
        if (a == null) return;
        a.runOnUiThread(() -> {
            if (a.webView != null) a.webView.evaluateJavascript(js, null);
        });
    }

    private void pushUpdateStatus(String stage, String text) {
        pushUpdateStatus(stage, text, -1);
    }

    private void pushUpdateStatus(String stage, String text, int percent) {
        try {
            JSONObject o = new JSONObject();
            o.put("stage", stage);
            o.put("text", text);
            if (percent >= 0) o.put("percent", Math.min(100, percent));
            pushJs("window.onUpdateStatus && window.onUpdateStatus(" + JSONObject.quote(o.toString()) + ")");
        } catch (Exception ignored) {
        }
    }

    private String appVersion() {
        try {
            return getPackageManager().getPackageInfo(getPackageName(), 0).versionName;
        } catch (Exception e) {
            return "0.0.0";
        }
    }

    private static int compareVersions(String a, String b) {
        String[] pa = a.replaceFirst("^[vV]", "").split("\\.");
        String[] pb = b.replaceFirst("^[vV]", "").split("\\.");
        int n = Math.max(pa.length, pb.length);
        for (int i = 0; i < n; i++) {
            int x = 0, y = 0;
            try { x = i < pa.length ? Integer.parseInt(pa[i].replaceAll("[^0-9].*$", "")) : 0; } catch (Exception ignored) {}
            try { y = i < pb.length ? Integer.parseInt(pb[i].replaceAll("[^0-9].*$", "")) : 0; } catch (Exception ignored) {}
            if (x != y) return x < y ? -1 : 1;
        }
        return 0;
    }

    private static String httpGetString(String url, int maxBytes, int timeoutMs) throws Exception {
        HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
        c.setConnectTimeout(timeoutMs);
        c.setReadTimeout(timeoutMs + 4000);
        c.setUseCaches(false);
        c.setRequestProperty("Accept", "application/vnd.github+json");
        c.setRequestProperty("User-Agent", "lan-projects-android");
        c.setRequestProperty("Cache-Control", "no-cache");
        c.setRequestProperty("Pragma", "no-cache");
        try {
            if (c.getResponseCode() != 200) throw new IllegalStateException("HTTP " + c.getResponseCode());
            java.io.ByteArrayOutputStream bos = new java.io.ByteArrayOutputStream();
            try (InputStream in = c.getInputStream()) {
                byte[] buf = new byte[16384];
                int n;
                while ((n = in.read(buf)) != -1) {
                    bos.write(buf, 0, n);
                    if (bos.size() > maxBytes) throw new IllegalStateException("response too large");
                }
            }
            return new String(bos.toByteArray(), StandardCharsets.UTF_8);
        } finally {
            c.disconnect();
        }
    }

    /** JS bridge: window.LanApp.* — version / update check / download+install. */
    public class LanApp {
        /** Show a bottom notification using the Android system text toast. */
        @JavascriptInterface
        public void nativeToast(String msg) {
            if (msg == null) return;
            final String text = msg.length() > 500 ? msg.substring(0, 500) : msg;
            runOnUiThread(() -> {
                try { Toast.makeText(getApplicationContext(), text, Toast.LENGTH_SHORT).show(); } catch (Exception ignored) {}
            });
        }

        /** Open an http(s) URL in the system browser (used by the GitHub / release cards). */
        @JavascriptInterface
        public void openUrl(String url) {
            if (url == null) return;
            Uri uri = Uri.parse(url);
            String scheme = uri.getScheme();
            if (!"http".equalsIgnoreCase(scheme) && !"https".equalsIgnoreCase(scheme)) return;
            runOnUiThread(() -> {
                try { startActivity(new Intent(Intent.ACTION_VIEW, uri)); } catch (Exception ignored) {}
            });
        }

        @JavascriptInterface
        public String getVersion() {
            return appVersion();
        }

        @JavascriptInterface
        public long getDeviceScore() {
            return deviceScore();
        }

        private void reportExistingHotspot(WifiManager.LocalOnlyHotspotReservation r) {
            String ssid = "", pass = "";
            if (Build.VERSION.SDK_INT >= 30) {
                String[] credentials = Api30Hotspot.credentials(r);
                if (credentials != null) {
                    ssid = credentials[0];
                    pass = credentials[1];
                }
            }
            if (ssid.isEmpty()) {
                try {
                    WifiConfiguration c = r.getWifiConfiguration();
                    if (c != null) {
                        ssid = c.SSID == null ? "" : c.SSID.replace("\"", "");
                        pass = c.preSharedKey == null ? "" : c.preSharedKey;
                    }
                } catch (Exception ignored) {}
            }
            String band = "";
            if (Build.VERSION.SDK_INT >= 36) {
                try { band = Api36Hotspot.bandOf(r); } catch (Throwable ignored) {}
            }
            pushHotspotResult(true, ssid, pass, null, band);
        }

        private WifiManager.LocalOnlyHotspotCallback newHotspotCallback(final WifiManager wm, final boolean prefer5G) {
            return new WifiManager.LocalOnlyHotspotCallback() {
                @Override
                public void onStarted(WifiManager.LocalOnlyHotspotReservation r) {
                    hotspotStarting = false;
                    hotspotReservation = r;
                    reportExistingHotspot(r);
                }
                @Override
                public void onFailed(int reason) {
                    if (prefer5G) {
                        Log.i(TAG, "5GHz local-only hotspot request failed (" + reason + "), falling back to default");
                        new Handler(Looper.getMainLooper()).postDelayed(() -> {
                            if (hotspotStarting) startDefaultHotspot(wm, false);
                        }, 250);
                        return;
                    }
                    hotspotStarting = false;
                    pushHotspotResult(false, null, null, "热点启动失败（" + reason + "）");
                }
                @Override
                public void onStopped() {
                    hotspotStarting = false;
                    hotspotReservation = null;
                    networkBindGeneration.incrementAndGet();
                    clearHotspotNetworkBinding();
                }
            };
        }

        private void launchHotspot(WifiManager wm, boolean retry) {
            if (Build.VERSION.SDK_INT >= 36) {
                try {
                    // Android 16+: prefer a 5GHz-only local-only AP (band 2 = BAND_5GHZ,
                    // channel 0 = framework auto-select). If the device rejects it,
                    // onFailed/startDefaultHotspot falls back to the old default call.
                    Api36Hotspot.start5GHz(wm, getMainExecutor(), newHotspotCallback(wm, true));
                    return;
                } catch (Throwable t) {
                    Log.w(TAG, "5GHz local-only hotspot unavailable, using default", t);
                }
            }
            startDefaultHotspot(wm, retry);
        }

        private void startDefaultHotspot(final WifiManager wm, final boolean retry) {
            try {
                wm.startLocalOnlyHotspot(newHotspotCallback(wm, false), new Handler(Looper.getMainLooper()));
            } catch (Exception e) {
                hotspotStarting = false;
                if (retry) {
                    // A previous request can still be active (previous fast
                    // transfer or Activity instance): drop it and retry once.
                    try { if (hotspotReservation != null) hotspotReservation.close(); } catch (Exception ignored) {}
                    hotspotReservation = null;
                    new Handler(Looper.getMainLooper()).postDelayed(() -> {
                        hotspotStarting = true;
                        launchHotspot(wm, false);
                    }, 600);
                } else {
                    pushHotspotResult(false, null, null, String.valueOf(e.getMessage()));
                }
            }
        }

        @JavascriptInterface
        public void startHotspot() {
            runOnUiThread(() -> {
                try {
                    WifiManager wm = (WifiManager) getApplicationContext().getSystemService(WIFI_SERVICE);
                    if (wm == null) { pushHotspotResult(false, null, null, "设备不支持热点"); return; }
                    try {
                        int ipInt = wm.getConnectionInfo() != null ? wm.getConnectionInfo().getIpAddress() : 0;
                        wifiIpBeforeHotspot = ipInt == 0 ? "" : String.format("%d.%d.%d.%d", ipInt & 255, (ipInt >> 8) & 255, (ipInt >> 16) & 255, (ipInt >> 24) & 255);
                    } catch (Exception ignored) {}
                    // Reuse an already running local-only hotspot instead of asking
                    // for a second one (Android throws "Caller already has an active
                    // LocalOnlyHotspot request").
                    if (hotspotReservation != null) {
                        try {
                            if (hotspotReservation.getWifiConfiguration() != null) {
                                reportExistingHotspot(hotspotReservation);
                                return;
                            }
                        } catch (Exception ignored) { hotspotReservation = null; }
                    }
                    if (hotspotStarting) return; // a request is already in flight
                    hotspotStarting = true;
                    launchHotspot(wm, true);
                } catch (Exception e) {
                    hotspotStarting = false;
                    pushHotspotResult(false, null, null, String.valueOf(e.getMessage()));
                }
            });
        }

        @JavascriptInterface
        public void stopHotspot() {
            runOnUiThread(() -> {
                hotspotStarting = false;
                networkBindGeneration.incrementAndGet();
                ConnectivityManager cm = getConnectivityManager();
                if (joinedNetworkCallback != null && cm != null) {
                    try { cm.unregisterNetworkCallback(joinedNetworkCallback); } catch (Exception ignored) {}
                }
                joinedNetworkCallback = null;
                clearHotspotNetworkBinding();
                try { if (hotspotReservation != null) hotspotReservation.close(); } catch (Exception ignored) {}
                hotspotReservation = null;
            });
        }

        /**
         * The host binds its process to its own LocalOnlyHotspot network once
         * the hotspot credentials have been handed to the peer. From then on
         * WebView + the Rust daemon reach the peer over the hotspot.
         */
        @JavascriptInterface
        public void useHotspotNetwork() {
            runOnUiThread(() -> {
                if (hotspotReservation != null && boundHotspotNetwork == null) bindToOwnHotspotNetwork();
            });
        }

        @JavascriptInterface
        public void joinHotspot(String ssid, String pass) {
            runOnUiThread(() -> {
                try {
                    ConnectivityManager cm = getConnectivityManager();
                    if (cm == null) { pushJoinedResult(false, null, null, "设备不支持网络连接"); return; }
                    // Cancel an older binding / request before joining this network.
                    networkBindGeneration.incrementAndGet();
                    if (joinedNetworkCallback != null) {
                        try { cm.unregisterNetworkCallback(joinedNetworkCallback); } catch (Exception ignored) {}
                        joinedNetworkCallback = null;
                    }
                    clearHotspotNetworkBinding();
                    WifiNetworkSpecifier.Builder b = new WifiNetworkSpecifier.Builder().setSsid(ssid);
                    if (pass != null && pass.length() >= 8) b.setWpa2Passphrase(pass);
                    NetworkRequest req = new NetworkRequest.Builder()
                            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                            .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                            .setNetworkSpecifier(b.build())
                            .build();
                    ConnectivityManager.NetworkCallback callback = new ConnectivityManager.NetworkCallback() {
                        @Override
                        public void onAvailable(Network network) {
                            if (joinedNetworkCallback != this) return;
                            // WifiNetworkSpecifier gives the app a private network
                            // that is NOT the system default. Without binding,
                            // WebView fetches and the Rust UDP socket stay on old
                            // WiFi / mobile data, so the hotspot host never sees
                            // this phone's discovery broadcasts.
                            bindHotspotNetwork(network);
                            // The IP assigned on the hotspot network must come from this
                            // Network's LinkProperties — enumerating interfaces can return
                            // the old router-WiFi IP (which is unreachable on the hotspot).
                            String ip = "";
                            String gateway = "";
                            try {
                                LinkProperties lp = cm.getLinkProperties(network);
                                if (lp != null) {
                                    for (LinkAddress la : lp.getLinkAddresses()) {
                                        InetAddress a = la.getAddress();
                                        if (a instanceof Inet4Address && !a.isLoopbackAddress()) { ip = a.getHostAddress(); break; }
                                    }
                                    for (android.net.RouteInfo r : lp.getRoutes()) {
                                        if (r.getDestination() != null && r.getDestination().getPrefixLength() == 0
                                                && r.getGateway() instanceof Inet4Address) {
                                            gateway = r.getGateway().getHostAddress();
                                            break;
                                        }
                                    }
                                }
                            } catch (Exception ignored) {}
                            pushJoinedResult(true, ip, gateway, null);
                        }
                        @Override
                        public void onUnavailable() {
                            if (joinedNetworkCallback != this) return;
                            joinedNetworkCallback = null;
                            networkBindGeneration.incrementAndGet();
                            clearHotspotNetworkBinding();
                            pushJoinedResult(false, null, null, "无法连接对方热点（请确认已允许定位权限并点「连接」）");
                        }
                        @Override
                        public void onLost(Network network) {
                            if (joinedNetworkCallback == this) {
                                joinedNetworkCallback = null;
                                networkBindGeneration.incrementAndGet();
                                clearHotspotNetworkBinding();
                            }
                        }
                    };
                    joinedNetworkCallback = callback;
                    try {
                        cm.requestNetwork(req, callback, new Handler(Looper.getMainLooper()));
                    } catch (Exception e) {
                        joinedNetworkCallback = null;
                        throw e;
                    }
                } catch (Exception e) {
                    pushJoinedResult(false, null, null, String.valueOf(e.getMessage()));
                }
            });
        }

        @JavascriptInterface
        public String getHotspotIp() {
            return hotspotIp();
        }

        @JavascriptInterface
        public String getSaveLocation() {
            return saveLocationJson();
        }

        @JavascriptInterface
        public void chooseSaveLocation() {
            runOnUiThread(() -> {
                try {
                    Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
                    i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                            | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
                    startActivityForResult(i, REQ_TREE);
                } catch (Exception e) {
                    pushJs("window.onSaveLocation && window.onSaveLocation(" + JSONObject.quote("{\"error\":\"无法打开文件夹选择器\"}") + ")");
                }
            });
        }

        @JavascriptInterface
        public void resetSaveLocation() {
            getSharedPreferences(PREFS, MODE_PRIVATE).edit().remove(KEY_TREE).remove(KEY_TREE_LABEL).apply();
            pushJs("window.onSaveLocation && window.onSaveLocation(" + JSONObject.quote(saveLocationJson()) + ")");
        }

        /**
         * Start a direct native send for the file just picked from the system
         * chooser. Returns false (so the web page can fall back to the normal
         * HTTP upload) when there is no picked content URI or it cannot be
         * opened. Returns true immediately after starting the worker thread;
         * completion is reported through window.onNativeSendDone(resultJson).
         */
        @JavascriptInterface
        public boolean sendPickedFile(String host, int port, String name, long size, String peer) {
            final Uri uri = lastPickedUri;
            final long h = sharedDaemon;
            if (uri == null || h == 0 || host == null || host.isEmpty() || port <= 0 || size < 0) return false;
            lastPickedUri = null;
            ParcelFileDescriptor pfd;
            try {
                pfd = getContentResolver().openFileDescriptor(uri, "r");
            } catch (Exception e) {
                Log.w(TAG, "open picked file failed", e);
                return false;
            }
            if (pfd == null) return false;
            final int fd;
            try {
                fd = pfd.detachFd();
            } catch (Exception e) {
                try { pfd.close(); } catch (Exception ignored) {}
                Log.w(TAG, "detach picked fd failed", e);
                return false;
            }
            final String fhost = host;
            final int fport = port;
            final String fname = name == null ? "file.bin" : name;
            final long fsize = size;
            final String fpeer = peer == null || peer.isEmpty() ? host : peer;
            new Thread(() -> {
                String result;
                try {
                    // Store only a reference to the original picked file (a persisted
                    // content URI) in history. No copy is made and no extra space is used.
                    result = RustEngine.nativeSendFd(h, fhost, fport, fd, fname, fsize, fpeer, uri.toString());
                } catch (Throwable t) {
                    Log.w(TAG, "nativeSendFd failed", t);
                    try {
                        JSONObject o = new JSONObject();
                        o.put("ok", false);
                        o.put("error", String.valueOf(t.getMessage()));
                        result = o.toString();
                    } catch (Exception ignored) {
                        result = "{\"ok\":false,\"error\":\"send failed\"}";
                    }
                }
                try {
                    pushJs("window.onNativeSendDone && window.onNativeSendDone(" + JSONObject.quote(result) + ")");
                } catch (Exception ignored) {}
            }, "lanp-send-fd").start();
            return true;
        }

        @JavascriptInterface
        public void openFile(String path, String mime) {
            try {
                File shared = new File(getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "Shared");
                File f = new File(path);
                if (!f.getCanonicalPath().startsWith(shared.getCanonicalPath() + File.separator) || !f.isFile()) return;
                String type = (mime == null || mime.isEmpty() || mime.startsWith("text/") || mime.contains("json")) ? "*/*" : mime;
                if (mime != null && mime.startsWith("application/")) type = mime;
                Intent i = new Intent(Intent.ACTION_VIEW);
                i.setDataAndType(OpenProvider.uriFor(f), type);
                i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
                startActivity(i);
            } catch (Exception e) {
                Log.w(TAG, "openFile failed", e);
            }
        }

        /**
         * Open the original file picked for sending. History stores the SAF
         * content URI + persisted read grant, so no copy lives in app storage.
         */
        @JavascriptInterface
        public void openSourceUri(String sourceUri, String mime) {
            try {
                Uri uri = Uri.parse(sourceUri == null ? "" : sourceUri);
                if (uri == null || !"content".equals(uri.getScheme())) return;
                String type = (mime == null || mime.isEmpty() || mime.startsWith("text/") || mime.contains("json")) ? "*/*" : mime;
                if (mime != null && mime.startsWith("application/")) type = mime;
                Intent i = new Intent(Intent.ACTION_VIEW);
                i.setDataAndType(uri, type);
                i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
                startActivity(i);
            } catch (Exception e) {
                Log.w(TAG, "openSourceUri failed", e);
                try { Toast.makeText(getApplicationContext(), "无法打开原文件，原文件可能已被移动或删除", Toast.LENGTH_SHORT).show(); } catch (Exception ignored) {}
            }
        }

        @JavascriptInterface
        public void checkUpdate() {
            new Thread(() -> {
                try {
                    JSONObject rel = new JSONObject(httpGetString(GITHUB_API, 262144, 10000));
                    String current = appVersion();
                    String tag = rel.optString("tag_name", "");
                    String name = rel.optString("name", tag);
                    boolean newer = compareVersions(tag, current) > 0;
                    String releaseNotes = rel.optString("body", "").trim();
                    if (releaseNotes.length() > 6000) releaseNotes = releaseNotes.substring(0, 6000);
                    String fallbackUrl = "https://github.com/jidanbings/lan-projects/releases/latest";
                    String html = rel.optString("html_url", fallbackUrl);
                    String apkUrl = "";
                    String apkApiUrl = "";
                    String apkDigest = "";
                    if (newer) {
                        JSONArray assets = rel.optJSONArray("assets");
                        if (assets != null) {
                            for (int i = 0; i < assets.length(); i++) {
                                JSONObject a = assets.optJSONObject(i);
                                if (a != null && a.optString("name", "").endsWith(".apk")) {
                                    apkUrl = a.optString("browser_download_url", "");
                                    apkApiUrl = a.optString("url", "");
                                    apkDigest = a.optString("digest", "");
                                    break;
                                }
                            }
                        }
                    }
                    JSONObject info = new JSONObject();
                    info.put("ok", true);
                    info.put("current", current);
                    info.put("latest", tag);
                    info.put("name", name);
                    info.put("notes", releaseNotes);
                    info.put("htmlUrl", html);
                    info.put("apkUrl", apkUrl);
                    info.put("apkApiUrl", apkApiUrl);
                    info.put("digest", apkDigest);
                    info.put("newer", newer);
                    pushJs("window.onUpdateInfo && window.onUpdateInfo(" + JSONObject.quote(info.toString()) + ")");
                } catch (Exception e) {
                    try {
                        JSONObject info = new JSONObject();
                        info.put("ok", false);
                        info.put("error", String.valueOf(e.getMessage()));
                        pushJs("window.onUpdateInfo && window.onUpdateInfo(" + JSONObject.quote(info.toString()) + ")");
                    } catch (Exception ignored) {}
                }
            }, "lan-update-check").start();
        }

        private String sha256Hex(File f) throws Exception {
            MessageDigest md = MessageDigest.getInstance("SHA-256");
            try (InputStream in = new FileInputStream(f)) {
                byte[] buf = new byte[65536];
                int n;
                while ((n = in.read(buf)) != -1) md.update(buf, 0, n);
            }
            StringBuilder sb = new StringBuilder();
            for (byte b : md.digest()) sb.append(String.format("%02x", b & 0xff));
            return sb.toString();
        }

        @JavascriptInterface
        public void pauseUpdate() {
            updatePaused = true;
            HttpURLConnection c = updateConnection;
            if (c != null) {
                try { c.disconnect(); } catch (Exception ignored) {}
            }
        }

        private String[] readUpdateMeta(File meta) {
            try {
                if (!meta.isFile()) return null;
                String[] lines = new String(Files.readAllBytes(meta.toPath()), StandardCharsets.UTF_8).split("\n", -1);
                if (lines.length >= 3 && !lines[0].isEmpty()) return lines;
            } catch (Exception ignored) {}
            return null;
        }

        private void writeUpdateMeta(File meta, String url, String etag, String lastModified) {
            try {
                Files.write(meta.toPath(), (url + "\n" + etag + "\n" + lastModified + "\n").getBytes(StandardCharsets.UTF_8));
            } catch (Exception e) {
                Log.w(TAG, "write update meta failed", e);
            }
        }

        @JavascriptInterface
        public void downloadUpdate(String url, String version, String apiUrl, String digest) {
            new Thread(() -> {
                updatePaused = false;
                try {
                    if (url == null || !url.startsWith("https://github.com/jidanbings/lan-projects/releases/")) {
                        throw new IllegalStateException("非官方下载地址");
                    }
                    ArrayList<String> candidates = new ArrayList<>();
                    candidates.add(url);
                    if (apiUrl != null && apiUrl.startsWith("https://api.github.com/repos/jidanbings/lan-projects/releases/assets/")) {
                        candidates.add(apiUrl);
                    }
                    for (String m : DOWNLOAD_MIRRORS) candidates.add(m + url);

                    File dir = new File(getCacheDir(), "update");
                    if (!dir.exists()) dir.mkdirs();
                    String safeVersion = version == null ? "latest" : version.replaceAll("[^0-9A-Za-z._-]", "_");
                    if (safeVersion.isEmpty()) safeVersion = "latest";
                    File apk = new File(dir, "lan-projects-" + safeVersion + ".apk");
                    String expectedSha = "";
                    if (digest != null) {
                        String d = digest.trim().toLowerCase(java.util.Locale.ROOT);
                        if (d.startsWith("sha256:")) d = d.substring(7);
                        if (d.matches("[0-9a-f]{64}")) expectedSha = d;
                    }
                    boolean usable = apk.isFile() && apk.length() >= 100000;
                    if (usable && !expectedSha.isEmpty()) {
                        try { usable = expectedSha.equalsIgnoreCase(sha256Hex(apk)); } catch (Exception e) { usable = false; }
                    }
                    if (!usable && apk.exists()) apk.delete();

                    if (!usable) {
                        File part = new File(dir, apk.getName() + ".part");
                        File meta = new File(dir, apk.getName() + ".part.meta");
                        String metaUrl = "", metaEtag = "", metaLastMod = "";
                        if (part.isFile() && meta.isFile()) {
                            String[] m = readUpdateMeta(meta);
                            if (m != null) { metaUrl = m[0]; metaEtag = m[1]; metaLastMod = m[2]; }
                        }
                        if (!part.isFile() || part.length() == 0 || metaUrl.isEmpty() || !candidates.contains(metaUrl)) {
                            part.delete(); meta.delete(); metaUrl = ""; metaEtag = ""; metaLastMod = "";
                        }
                        ArrayList<String> ordered = new ArrayList<>();
                        if (!metaUrl.isEmpty()) ordered.add(metaUrl);
                        for (String u : candidates) if (!ordered.contains(u)) ordered.add(u);

                        pushUpdateStatus("downloading", part.length() > 0 ? "正在恢复下载…" : "正在下载更新…", -1);
                        boolean ok = false, paused = false;
                        int lastPercent = -1;
                        final int MAX_ATTEMPTS = 7;
                        for (int ci = 0; ci < ordered.size() && !ok && !paused; ci++) {
                            String u = ordered.get(ci);
                            if (!u.equals(metaUrl) && part.exists()) {
                                part.delete(); meta.delete(); metaUrl = ""; metaEtag = ""; metaLastMod = ""; lastPercent = -1;
                            }
                            for (int attempt = 0; attempt < MAX_ATTEMPTS && !ok && !paused; attempt++) {
                                if (updatePaused) { paused = true; break; }
                                HttpURLConnection c = null;
                                boolean hardError = false;
                                try {
                                    long pos = part.isFile() ? part.length() : 0;
                                    if (pos > 0 && !u.equals(metaUrl)) {
                                        part.delete(); meta.delete(); pos = 0; metaUrl = ""; metaEtag = ""; metaLastMod = "";
                                    }
                                    c = (HttpURLConnection) new URL(u).openConnection();
                                    updateConnection = c;
                                    if (updatePaused) { paused = true; break; }
                                    c.setConnectTimeout(9000);
                                    c.setReadTimeout(20000);
                                    c.setRequestProperty("User-Agent", "lan-projects-android");
                                    if (u.startsWith("https://api.github.com/")) {
                                        c.setRequestProperty("Accept", "application/octet-stream");
                                    }
                                    c.setInstanceFollowRedirects(true);
                                    if (pos > 0) {
                                        c.setRequestProperty("Range", "bytes=" + pos + "-");
                                        if (!metaEtag.isEmpty()) c.setRequestProperty("If-Range", metaEtag);
                                    }
                                    int code = c.getResponseCode();
                                    if (code == 416 && pos > 0 && !expectedSha.isEmpty()
                                            && expectedSha.equalsIgnoreCase(sha256Hex(part))) {
                                        if (apk.exists()) apk.delete();
                                        if (part.renameTo(apk)) {
                                            ok = true;
                                            break;
                                        }
                                    }
                                    if (code != 200 && code != 206) {
                                        hardError = true;
                                        throw new IllegalStateException("HTTP " + code);
                                    }
                                    boolean append = (code == 206 && pos > 0);
                                    long total = 0;
                                    String cr = c.getHeaderField("Content-Range");
                                    if (cr != null) {
                                        int slash = cr.lastIndexOf('/');
                                        if (slash >= 0) {
                                            try { total = Long.parseLong(cr.substring(slash + 1)); } catch (Exception ignored) {}
                                        }
                                    }
                                    if (total <= 0) {
                                        long cl = c.getContentLengthLong();
                                        if (cl > 0) total = cl + (append ? pos : 0);
                                    }
                                    if (!append) pos = 0;
                                    String etag = c.getHeaderField("ETag");
                                    if (etag == null) etag = "";
                                    String lm = c.getHeaderField("Last-Modified");
                                    if (lm == null) lm = "";
                                    metaUrl = u; metaEtag = etag; metaLastMod = lm;
                                    writeUpdateMeta(meta, u, etag, lm);
                                    long got = pos;
                                    int lastPct = -1;
                                    if (total > 0 && got > 0) {
                                        lastPct = (int) Math.min(100, got * 100 / total);
                                        lastPercent = lastPct;
                                        pushUpdateStatus("downloading", "已恢复下载 " + lastPct + "%", lastPct);
                                    } else if (got > 0) {
                                        pushUpdateStatus("downloading", "正在继续下载…", -1);
                                    }
                                    try (InputStream in = c.getInputStream(); OutputStream out = new FileOutputStream(part, append)) {
                                        byte[] buf = new byte[16384];
                                        int n;
                                        long lastBytesReport = 0;
                                        while ((n = in.read(buf)) != -1) {
                                            if (updatePaused) { paused = true; break; }
                                            out.write(buf, 0, n);
                                            got += n;
                                            if (total > 0) {
                                                int pct = (int) (got * 100 / total);
                                                if (pct > 100) pct = 100;
                                                if (pct >= lastPct + 1) {
                                                    lastPct = pct;
                                                    lastPercent = pct;
                                                    pushUpdateStatus("downloading", "正在下载更新 " + pct + "%", pct);
                                                }
                                            } else if (got - lastBytesReport >= 262144) {
                                                lastBytesReport = got;
                                                pushUpdateStatus("downloading", "已下载 " + String.format(java.util.Locale.ROOT, "%.1f", got / 1048576.0) + " MB");
                                            }
                                        }
                                    }
                                    if (paused) break;
                                    if (total > 0 && got < total) throw new java.io.IOException("连接提前中断");
                                    if (!expectedSha.isEmpty() && !expectedSha.equalsIgnoreCase(sha256Hex(part))) {
                                        hardError = true;
                                        throw new IllegalStateException("更新包校验失败");
                                    }
                                    if (apk.exists()) apk.delete();
                                    if (!part.renameTo(apk)) throw new IllegalStateException("写入更新包失败");
                                    ok = true;
                                    break;
                                } catch (Exception e) {
                                    if (updatePaused) { paused = true; break; }
                                    Log.w(TAG, "update source attempt failed: " + u + " attempt=" + (attempt + 1), e);
                                    if (hardError) {
                                        if ("更新包校验失败".equals(e.getMessage())) {
                                            part.delete(); meta.delete(); metaUrl = ""; metaEtag = ""; metaLastMod = ""; lastPercent = -1;
                                        }
                                        break;
                                    }
                                    if (part.length() <= 0 || attempt + 1 >= MAX_ATTEMPTS) break;
                                    try { Thread.sleep(800); } catch (InterruptedException ie) { paused = true; break; }
                                    if (updatePaused) { paused = true; break; }
                                    pushUpdateStatus("downloading",
                                        lastPercent >= 0 ? ("连接中断，正在从 " + lastPercent + "% 继续…") : "连接中断，正在重试…",
                                        lastPercent);
                                } finally {
                                    if (c != null) { try { c.disconnect(); } catch (Exception ignored) {} }
                                    updateConnection = null;
                                }
                            }
                            if (ok || paused) break;
                            if (ci + 1 < ordered.size()) {
                                part.delete(); meta.delete(); metaUrl = ""; metaEtag = ""; metaLastMod = ""; lastPercent = -1;
                            }
                        }
                        if (paused) {
                            updatePaused = false;
                            updateConnection = null;
                            pushUpdateStatus("paused", "已暂停，点击继续下载", lastPercent);
                            return;
                        }
                        if (!ok) {
                            if (part.isFile() && part.length() > 0) {
                                throw new IllegalStateException("下载中断，已保存进度，点击重试可继续");
                            }
                            throw new IllegalStateException("官方源和备用源都下载失败，请检查网络后重试");
                        }
                    }
                    if (!getPackageManager().canRequestPackageInstalls()) {
                        pushUpdateStatus("need-permission", "请在系统设置中允许「安装未知应用」，返回后再点下载安装");
                        try {
                            startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + getPackageName())));
                        } catch (Exception ignored) {}
                        return;
                    }
                    pushUpdateStatus("install", "下载完成，正在打开安装器…");
                    runOnUiThread(() -> {
                        try {
                            Intent i = new Intent(Intent.ACTION_VIEW);
                            i.setDataAndType(UpdateProvider.uriFor(apk), "application/vnd.android.package-archive");
                            i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
                            startActivity(i);
                        } catch (Exception e) {
                            pushUpdateStatus("error", "无法启动安装器：" + e.getMessage());
                        }
                    });
                } catch (Exception e) {
                    try {
                        pushUpdateStatus("error", "更新失败：" + e.getMessage());
                    } catch (Exception ignored) {}
                } finally {
                    updateConnection = null;
                    updatePaused = false;
                }
            }, "lan-update-download").start();
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        if (requestCode == REQ_TREE) {
            if (resultCode == RESULT_OK && data != null && data.getData() != null) {
                Uri uri = data.getData();
                try {
                    getContentResolver().takePersistableUriPermission(uri,
                            Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
                } catch (Exception ignored) {}
                String label = uri.getLastPathSegment();
                if (label != null) {
                    int c = label.lastIndexOf(':');
                    if (c >= 0) label = label.substring(c + 1);
                    if (label.startsWith("/")) label = label.substring(1);
                    if (label.trim().isEmpty()) label = "已选文件夹";
                }
                getSharedPreferences(PREFS, MODE_PRIVATE).edit()
                        .putString(KEY_TREE, uri.toString())
                        .putString(KEY_TREE_LABEL, label)
                        .apply();
            }
            pushJs("window.onSaveLocation && window.onSaveLocation(" + JSONObject.quote(saveLocationJson()) + ")");
            return;
        }
        if (requestCode == REQ_FILE) {
            Uri picked = (resultCode == RESULT_OK && data != null) ? data.getData() : null;
            lastPickedUri = picked;
            if (picked != null) {
                try {
                    getContentResolver().takePersistableUriPermission(picked, Intent.FLAG_GRANT_READ_URI_PERMISSION);
                } catch (Exception ignored) {}
            }
            Uri[] result = picked == null ? null : new Uri[]{picked};
            if (pendingFiles != null) {
                pendingFiles.onReceiveValue(result);
                pendingFiles = null;
            }
            return;
        }
        super.onActivityResult(requestCode, resultCode, data);
    }

    @Override
    public void onBackPressed() {
        if (webView != null) {
            webView.evaluateJavascript("(window.lanBack && window.lanBack()) ? 'true' : 'false'", value -> {
                if (!"\"true\"".equals(value) && !"true".equals(value)) finish();
            });
        } else {
            finish();
        }
    }

    // ------------------------------------------------------------ fast transfer (hotspot)

    /** "Better phone" score: newer Android + more RAM + more battery hosts the hotspot. */
    private long deviceScore() {
        long sdk = Build.VERSION.SDK_INT;
        long memMb = 0;
        try {
            android.app.ActivityManager am = (android.app.ActivityManager) getSystemService(ACTIVITY_SERVICE);
            android.app.ActivityManager.MemoryInfo mi = new android.app.ActivityManager.MemoryInfo();
            if (am != null) { am.getMemoryInfo(mi); memMb = mi.totalMem >> 20; }
        } catch (Exception ignored) {}
        long battery = 50;
        try {
            Intent b = registerReceiver(null, new android.content.IntentFilter(Intent.ACTION_BATTERY_CHANGED));
            if (b != null) {
                int lvl = b.getIntExtra("level", 50), sc = b.getIntExtra("scale", 100);
                if (sc > 0) battery = Math.round(lvl * 100.0 / sc);
            }
        } catch (Exception ignored) {}
        return sdk * 100000L + memMb * 100L + battery;
    }

    private ConnectivityManager getConnectivityManager() {
        try {
            return (ConnectivityManager) getApplicationContext().getSystemService(CONNECTIVITY_SERVICE);
        } catch (Exception e) {
            return null;
        }
    }

    /** Some WiFi chipsets / ROMs filter UDP broadcast unless a multicast lock is held. */
    private void acquireDiscoveryMulticastLock() {
        try {
            if (discoveryMulticastLock == null) {
                WifiManager wm = (WifiManager) getApplicationContext().getSystemService(WIFI_SERVICE);
                if (wm == null) return;
                discoveryMulticastLock = wm.createMulticastLock("lanp-discovery");
                discoveryMulticastLock.setReferenceCounted(false);
            }
            if (!discoveryMulticastLock.isHeld()) discoveryMulticastLock.acquire();
        } catch (Exception e) {
            Log.w(TAG, "multicast lock failed", e);
        }
    }

    /** The Rust UDP socket was created before the network changed: recreate it
     *  after bind/unbind so discovery uses the process's current network. */
    private void rebindDiscoveryAsync() {
        final long h = sharedDaemon;
        if (h == 0) return;
        new Thread(() -> {
            try {
                RustEngine.nativeRebindDiscovery(h);
            } catch (Throwable t) {
                Log.w(TAG, "rebind discovery failed", t);
            }
        }, "lanp-udp-rebind").start();
    }

    private void bindHotspotNetwork(Network network) {
        if (network == null) return;
        ConnectivityManager cm = getConnectivityManager();
        if (cm == null) return;
        try {
            if (cm.bindProcessToNetwork(network)) {
                boundHotspotNetwork = network;
                rebindDiscoveryAsync();
                Log.i(TAG, "process bound to hotspot network");
            }
        } catch (Exception e) {
            Log.w(TAG, "bindProcessToNetwork failed", e);
        }
    }

    private void clearHotspotNetworkBinding() {
        boolean had = boundHotspotNetwork != null;
        boundHotspotNetwork = null;
        ConnectivityManager cm = getConnectivityManager();
        if (cm != null) {
            try { cm.bindProcessToNetwork(null); } catch (Exception ignored) {}
        }
        if (had) rebindDiscoveryAsync();
    }

    /** Find the app's LocalOnlyHotspot AP network (WiFi, no internet capability)
     *  and bind the process to it. Do this after the hand-off command was sent:
     *  binding earlier would prevent reaching the peer on the old WiFi. */
    private void bindToOwnHotspotNetwork() {
        if (hotspotBindInProgress) return;
        hotspotBindInProgress = true;
        final long generation = networkBindGeneration.incrementAndGet();
        new Thread(() -> {
            try {
                ConnectivityManager cm = getConnectivityManager();
                if (cm == null) return;
                for (int attempt = 0; attempt < 40; attempt++) {
                    if (generation != networkBindGeneration.get()) return;
                    try {
                        Network[] networks = cm.getAllNetworks();
                        if (networks != null) {
                            for (Network n : networks) {
                                NetworkCapabilities cap = cm.getNetworkCapabilities(n);
                                if (cap == null || !cap.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
                                        || cap.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) continue;
                                LinkProperties lp = cm.getLinkProperties(n);
                                boolean hasV4 = false;
                                if (lp != null) {
                                    for (LinkAddress la : lp.getLinkAddresses()) {
                                        if (la.getAddress() instanceof Inet4Address) { hasV4 = true; break; }
                                    }
                                }
                                if (!hasV4) continue;
                                if (generation != networkBindGeneration.get()) return;
                                bindHotspotNetwork(n);
                                return;
                            }
                        }
                    } catch (Exception ignored) {}
                    try { Thread.sleep(150); } catch (InterruptedException e) { return; }
                }
                Log.i(TAG, "own hotspot network not found for binding");
            } finally {
                hotspotBindInProgress = false;
            }
        }, "lanp-hotspot-net").start();
    }

    private String hotspotIp() {
        try {
            java.util.Enumeration<NetworkInterface> ifs = NetworkInterface.getNetworkInterfaces();
            String fallback = "";
            while (ifs != null && ifs.hasMoreElements()) {
                NetworkInterface ni = ifs.nextElement();
                if (!ni.isUp() || ni.isLoopback()) continue;
                java.util.Enumeration<InetAddress> addrs = ni.getInetAddresses();
                while (addrs.hasMoreElements()) {
                    InetAddress a = addrs.nextElement();
                    if (a instanceof java.net.Inet4Address && !a.isLoopbackAddress()) {
                        String ip = a.getHostAddress();
                        // When the phone keeps its router WiFi while serving a local-only
                        // hotspot, ignore that old WiFi IP: it is not reachable from the
                        // hotspot clients (this was why the other phone "connected but
                        // could never send").
                        if (!wifiIpBeforeHotspot.isEmpty() && ip.equals(wifiIpBeforeHotspot)) continue;
                        if (ip.startsWith("192.168.43.") || ip.startsWith("192.168.4.")) return ip;
                        if (fallback.isEmpty()) fallback = ip;
                    }
                }
            }
            return fallback;
        } catch (Exception e) { return ""; }
    }

    private void pushHotspotResult(boolean ok, String ssid, String pass, String error) {
        pushHotspotResult(ok, ssid, pass, error, "");
    }

    private void pushHotspotResult(boolean ok, String ssid, String pass, String error, String band) {
        try {
            JSONObject o = new JSONObject();
            o.put("ok", ok);
            if (ssid != null) o.put("ssid", ssid);
            if (pass != null) o.put("pass", pass);
            if (band != null && !band.isEmpty()) o.put("band", band);
            if (error != null) o.put("error", error);
            pushJs("window.onHotspot && window.onHotspot(" + JSONObject.quote(o.toString()) + ")");
        } catch (Exception ignored) {}
    }

    /** API 30+ SSID/passphrase getters, isolated so older devices never load them. */
    private static final class Api30Hotspot {
        static String[] credentials(WifiManager.LocalOnlyHotspotReservation r) {
            try {
                android.net.wifi.SoftApConfiguration c = r.getSoftApConfiguration();
                if (c == null) return null;
                String ssid = c.getSsid();
                String pass = c.getPassphrase();
                if (ssid == null) ssid = "";
                if (pass == null) pass = "";
                return new String[]{ssid, pass};
            } catch (Throwable t) {
                return null;
            }
        }
    }

    /** Android 16 (API 36): request a 5GHz local-only AP with auto channel selection. */
    private static final class Api36Hotspot {
        static void start5GHz(WifiManager wm, java.util.concurrent.Executor executor,
                              WifiManager.LocalOnlyHotspotCallback callback) {
            android.util.SparseIntArray channels = new android.util.SparseIntArray();
            channels.put(android.net.wifi.SoftApConfiguration.BAND_5GHZ, 0);
            android.net.wifi.SoftApConfiguration config =
                    new android.net.wifi.SoftApConfiguration.Builder().setChannels(channels).build();
            wm.startLocalOnlyHotspotWithConfiguration(config, executor, callback);
        }

        static String bandOf(WifiManager.LocalOnlyHotspotReservation r) {
            try {
                android.util.SparseIntArray channels = r.getSoftApConfiguration().getChannels();
                if (channels == null) return "";
                boolean b5 = channels.indexOfKey(android.net.wifi.SoftApConfiguration.BAND_5GHZ) >= 0;
                boolean b24 = channels.indexOfKey(android.net.wifi.SoftApConfiguration.BAND_2GHZ) >= 0;
                if (b5 && b24) return "2.4GHz + 5GHz";
                if (b5) return "5GHz";
                if (b24) return "2.4GHz";
            } catch (Throwable ignored) {}
            return "";
        }
    }

    private void pushJoinedResult(boolean ok, String ip, String gateway, String error) {
        try {
            JSONObject o = new JSONObject();
            o.put("ok", ok);
            if (ok) {
                o.put("ip", ip != null && !ip.isEmpty() ? ip : hotspotIp());
                if (gateway != null && !gateway.isEmpty()) o.put("gateway", gateway);
            }
            if (error != null) o.put("error", error);
            pushJs("window.onHotspotJoined && window.onHotspotJoined(" + JSONObject.quote(o.toString()) + ")");
        } catch (Exception ignored) {}
    }

    @Override
    protected void onDestroy() {
        // Do NOT close the hotspot here: the daemon and hotspot are process-wide
        // now. Closing on Activity destroy (file picker / rotation) broke the link.
        if (currentInstance == this) currentInstance = null;
        publishing = false;
        if (publisherThread != null) {
            publisherThread.interrupt();
            publisherThread = null;
        }
        if (pendingFiles != null) {
            pendingFiles.onReceiveValue(null);
            pendingFiles = null;
        }
        if (webView != null) {
            webView.stopLoading();
            webView.loadUrl("about:blank");
            webView.destroy();
            webView = null;
        }
        // Keep the daemon (static sharedDaemon) alive for the whole process:
        // the next Activity instance reuses the same engine/sockets, so quick
        // reopen / rotation can never hit EADDRINUSE. Sockets are released by
        // the OS when the process exits. (webView was destroyed above.)
        daemon = 0;
        super.onDestroy();
    }
}

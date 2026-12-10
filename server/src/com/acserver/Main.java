package com.acserver;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.graphics.Point;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.view.Display;
import android.view.InputEvent;
import android.view.KeyEvent;
import android.view.KeyCharacterMap;
import android.view.MotionEvent;
import android.view.Surface;
import android.hardware.input.InputManager;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;

/**
 * ac-server: minimal Android capture/control server, run via app_process.
 * No APK install, no root. Two abstract sockets: "acvideo" and "accontrol"
 * (forwarded by adb to localhost TCP ports on the PC).
 */
public final class Main {
    // ---- wire protocol (mirror of crates/protocol) ----
    static final int KIND_VIDEO_CONFIG = 0x01;
    static final int KIND_VIDEO_FRAME = 0x02;
    static final int KIND_TOUCH = 0x10;
    static final int KIND_KEY = 0x11;
    static final int KIND_SCROLL = 0x12;
    static final int KIND_TEXT = 0x13;
    static final int KIND_ANDROID_KEY = 0x14;
    static final int KIND_CLIPBOARD_SET = 0x15;
    static final int KIND_REQUEST_KEYFRAME = 0x16;
    static final int KIND_PING = 0x17;
    static final int KIND_SET_CAPTURE_SIZE = 0x18;
    static final int KIND_PONG = 0x20;
    static final int KIND_CLIPBOARD = 0x21;
    static final int KIND_DEVICE_INFO = 0x22;
    static final int PROTOCOL_VERSION = 2;
    static final int MAX_PAYLOAD = 16 * 1024 * 1024;

    static final String VIDEO_SOCKET = "acvideo";
    static final String CONTROL_SOCKET = "accontrol";

    static volatile int optMaxSize = 1920;
    static volatile int optFps = 60;
    static volatile int optBitrate = 8_000_000;
    static volatile String optCodec = "h264";
    static volatile int optKeyframeIntervalSec = 10;
    static volatile int optEncVariant = 0;
    static boolean lowLatLogged;

    static volatile MediaCodec encoder;
    static volatile VirtualDisplay virtualDisplay;
    static volatile int encWidth;
    static volatile int encHeight;
    static volatile boolean reconfigureRequested;
    static volatile OutputStream controlOut;
    static volatile String lastClipboardSent;
    static long dequeueEmpty;
    static long captureLogged;
    static long encodeLogged;
    static long framesOut;
    static volatile boolean clipboardPollDead;

    static InputManager inputManager;
    static Method injectMethod;
    static Method syncFrameMethod;
    static DisplayManager displayManager;
    static Context context;
    static long touchDownTime;

    private static String argValue(String arg) {
        int eq = arg.indexOf('=');
        return eq >= 0 ? arg.substring(eq + 1) : "";
    }

    public static void main(String[] args) {
        for (int i = 0; i < args.length; i++) {
            if (args[i].startsWith("--max-size=")) optMaxSize = Integer.parseInt(argValue(args[i]));
            else if (args[i].startsWith("--fps=")) optFps = Integer.parseInt(argValue(args[i]));
            else if (args[i].startsWith("--bitrate=")) optBitrate = Integer.parseInt(argValue(args[i]));
            else if (args[i].startsWith("--video-codec=")) optCodec = argValue(args[i]);
            else if (args[i].startsWith("--keyframe-interval="))
                optKeyframeIntervalSec = Integer.parseInt(argValue(args[i]));
            else if (args[i].startsWith("--enc-variant="))
                optEncVariant = Integer.parseInt(argValue(args[i]));
        }
        System.err.println("ac-server: starting (api=" + Build.VERSION.SDK_INT
                + ", maxSize=" + optMaxSize + ", fps=" + optFps + ", bitrate=" + optBitrate
                + ", codec=" + optCodec + ")");
        // app_process main thread has no Looper by default; clipboard APIs need one.
        try { Looper.prepare(); } catch (RuntimeException ignored) {}
        Looper looper = Looper.myLooper();

        try {
            context = appProcessContext();
            // (package forced after DisplayManager creation below)
            displayManager = createDisplayManager(context);
            forceShellPackageName();
            initInputManager();
        } catch (Throwable t) {
            log("init failed", t);
            return;
        }

        System.err.println("ac-server: init ok, starting control+video servers");
        Thread controlThread = new Thread(Main::controlServerLoop, "ac-control");
        controlThread.start();
        Thread clipThread = new Thread(() -> clipboardPollLoop(), "ac-clipboard");
        clipThread.start();

        // Video server loop: one listening socket for the process lifetime;
        // accept -> stream until disconnect -> accept again (reconnection).
        LocalServerSocket videoServer;
        try {
            videoServer = new LocalServerSocket(VIDEO_SOCKET);
        } catch (Throwable t) {
            log("video socket bind failed", t);
            return;
        }
        System.err.println("ac-server: video socket listening");
        while (true) {
            try {
                videoAcceptLoop(videoServer, looper);
            } catch (Throwable t) {
                log("video server error", t);
                try { Thread.sleep(200); } catch (InterruptedException ignored) {}
            } finally {
                teardownCapture();
            }
        }
    }

    private static Context appProcessContext() throws Exception {
        // app_process runs without an ActivityThread context; use the
        // system context via ActivityThread.systemMain().
        Class<?> at = Class.forName("android.app.ActivityThread");
        Method m = at.getMethod("currentApplication");
        Object app = m.invoke(null);
        Context base;
        if (app instanceof Context) {
            base = (Context) app;
        } else {
            Method sys = at.getMethod("systemMain");
            Object thread = sys.invoke(null);
            Method getSys = at.getMethod("getSystemContext");
            base = (Context) getSys.invoke(thread);
        }
        // Modern Android verifies that the calling package name matches the
        // calling uid (shell = 2000 -> package "com.android.shell") for
        // createVirtualDisplay and ClipboardManager. Present that package.
        final Context baseCtx = base;
        return new android.content.ContextWrapper(baseCtx) {
            @Override public String getPackageName() { return "com.android.shell"; }
            @Override public String getOpPackageName() { return "com.android.shell"; }
        };
    }

    // InputManager.getInstance()/injectInputEvent are @SystemApi (hidden);
    // access them reflectively. MODE_ASYNC == 0.
    private static final int INJECT_MODE_ASYNC = 0;

    /**
     * Build a DisplayManager bound to our (shell-package) wrapper context.
     * The framework service checks packageName against the calling uid;
     * services obtained via the system context carry package "android",
     * which does not belong to shell (2000) and is rejected on API 35.
     */
    /**
     * DisplayManagerGlobal sends a process-wide sCurrentPackageName captured
     * from the first Context it sees; the system context would give
     * "android", rejected for shell uid 2000 on API 35. Force it (and
     * re-force before each createVirtualDisplay, in case anything
     * re-initializes it).
     */
    private static void forceShellPackageName() {
        try {
            Class<?> global = Class.forName("android.hardware.display.DisplayManagerGlobal");
            java.lang.reflect.Field f = global.getDeclaredField("sCurrentPackageName");
            f.setAccessible(true);
            f.set(null, "com.android.shell");
        } catch (Throwable t) {
            System.err.println("ac-server: could not set DisplayManagerGlobal package: " + t);
        }
    }

    private static DisplayManager createDisplayManager(Context ctx) throws Exception {
        try {
            // Hidden (Context) ctor (present at runtime, absent from SDK
            // stubs): DisplayManagerGlobal captures this context (and its
            // package name) on first creation, so this must run before
            // anything else touches DisplayManagerGlobal. Our ctx is the
            // shell-package wrapper, not the system context.
            java.lang.reflect.Constructor<DisplayManager> ctor =
                    DisplayManager.class.getDeclaredConstructor(Context.class);
            ctor.setAccessible(true);
            return ctor.newInstance(ctx);
        } catch (Throwable t) {
            System.err.println("ac-server: DisplayManager(ctx) failed (" + t
                    + "), falling back to system service");
            return (DisplayManager) ctx.getSystemService(Context.DISPLAY_SERVICE);
        }
    }

    private static ClipboardManager createClipboardManager() throws Exception {
        try {
            // Declared (hidden) single-arg constructor bound to our wrapper
            // context, so the service sees package "com.android.shell".
            java.lang.reflect.Constructor<ClipboardManager> ctor =
                    ClipboardManager.class.getDeclaredConstructor(Context.class);
            ctor.setAccessible(true);
            return ctor.newInstance(context);
        } catch (Throwable t) {
            System.err.println("ac-server: reflective ClipboardManager failed: " + t);
            return (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
        }
    }

    private static void initInputManager() throws Exception {
        Class<?> clazz = Class.forName("android.hardware.input.InputManager");
        Method getInstance = clazz.getMethod("getInstance");
        inputManager = (InputManager) getInstance.invoke(null);
        injectMethod = clazz.getMethod("injectInputEvent", InputEvent.class, int.class);
    }

    private static void inject(InputEvent event) {
        try {
            injectMethod.invoke(inputManager, event, INJECT_MODE_ASYNC);
        } catch (Throwable t) {
            // INJECT_EVENTS permission is missing on some OEM builds.
            logOnce("inject failed (INJECT_EVENTS?)", t);
        }
    }

    static boolean injectLogged;
    private static void logOnce(String msg, Throwable t) {
        if (!injectLogged) {
            injectLogged = true;
            System.err.println("ac-server: " + msg + ": " + t);
        }
    }

    // ================= capture =================

    private static void videoAcceptLoop(LocalServerSocket server, Looper looper) throws Exception {
        LocalSocket socket = server.accept();
        OutputStream out = new BufferedOutputStream(socket.getOutputStream(), 1 << 16);
        System.err.println("ac-server: video client connected");

        Display display = displayManager.getDisplay(Display.DEFAULT_DISPLAY);
        Point physical = new Point();
        display.getRealSize(physical);

        setupEncoder(display, physical, out, looper);

        MediaCodec enc = encoder;
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        byte[] header = new byte[64 * 1024];
        while (true) {
            if (reconfigureRequested) {
                reconfigureRequested = false;
                teardownCapture();
                Point p = new Point();
                display.getRealSize(p);
                setupEncoder(display, p, out, looper);
                enc = encoder;
                continue;
            }
            // Detect rotation: real size swaps when the device rotates.
            Point now = new Point();
            display.getRealSize(now);
            int[] sz = computeEncodeSize(now.x, now.y, optMaxSize);
            if (sz[0] != encWidth || sz[1] != encHeight) {
                teardownCapture();
                setupEncoder(display, now, out, looper);
                enc = encoder;
                continue;
            }
            int idx;
            try {
                idx = enc.dequeueOutputBuffer(info, 10_000);
            } catch (IllegalStateException e) {
                break;
            }
            if (idx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) continue;
            if (idx < 0) continue;
            if (++framesOut == 1) {
                System.err.println("ac-server: first encoded buffer size=" + info.size
                        + " flags=" + info.flags);
            }
            try {
                ByteBuffer buf = enc.getOutputBuffer(idx);
                if (buf == null || info.size <= 0) { enc.releaseOutputBuffer(idx, false); continue; }
                boolean isConfig = (info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0;
                boolean isKey = (info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0;
                if (isConfig) {
                    if (info.size <= header.length) {
                        buf.position(info.offset); buf.get(header, 0, info.size);
                        long nowNs = System.nanoTime();
                        writeFrame(out, KIND_VIDEO_FRAME, framePayload(nowNs, nowNs, false, true,
                                header, info.size));
                    }
                } else {
                    byte[] data = new byte[info.size];
                    buf.position(info.offset); buf.get(data);
                    long captureNs = captureTimeNs(info);
                    long nowNs = System.nanoTime();
                    if (++encodeLogged <= 8) {
                        System.err.println("ac-server: encode latency sample #" + encodeLogged
                                + "=" + (nowNs - captureNs) / 1_000_000.0 + "ms");
                    }
                    writeFrame(out, KIND_VIDEO_FRAME, framePayload(captureNs, nowNs, isKey, false,
                            data, data.length));
                }
                enc.releaseOutputBuffer(idx, false);
            } catch (IOException e) {
                System.err.println("ac-server: video client disconnected: " + e);
                break;
            } catch (Throwable t) {
                log("encode loop", t);
                break;
            }
        }
        try { enc.stop(); } catch (Throwable ignored) {}
        try { enc.release(); } catch (Throwable ignored) {}
    }

    private static byte[] framePayload(long captureNs, long encodedNs, boolean key,
                                       boolean config, byte[] data, int len) {
        byte[] p = new byte[17 + len];
        for (int i = 0; i < 8; i++) p[i] = (byte) (captureNs >>> (56 - 8 * i));
        for (int i = 0; i < 8; i++) p[8 + i] = (byte) (encodedNs >>> (56 - 8 * i));
        p[16] = (byte) ((key ? 1 : 0) | (config ? 2 : 0));
        System.arraycopy(data, 0, p, 17, len);
        return p;
    }

    /**
     * Real capture time of an encoder output buffer, in ns on the device
     * monotonic clock (same base as System.nanoTime()). MediaCodec reports
     * presentationTimeUs in microseconds for ByteBuffer input, but for
     * Surface input the buffer timestamp is passed through in nanoseconds
     * on every build tested; pick the interpretation closest to "now".
     */
    private static long captureTimeNs(MediaCodec.BufferInfo info) {
        long now = System.nanoTime();
        long t = info.presentationTimeUs;
        long asMicro = t * 1000L;
        long microErr = Math.abs(asMicro - now);
        long nanoErr = Math.abs(t - now);
        long ns = microErr <= nanoErr ? asMicro : t;
        if (++captureLogged <= 4) {
            System.err.println("ac-server: capture timestamp check #" + captureLogged
                    + " presentationTimeUs=" + t + " interpretedAsNs=" + ns
                    + " nanoTimeNow=" + now
                    + " ageMs=" + (now - ns) / 1_000_000.0
                    + " (microErr=" + microErr + " nanoErr=" + nanoErr + ")");
        }
        return ns;
    }

    static int[] computeEncodeSize(int w, int h, int maxSize) {
        if (w <= 0 || h <= 0) { w = 1080; h = 2400; }
        int tw = w, th = h;
        if (maxSize > 0 && Math.max(w, h) > maxSize) {
            if (w >= h) { tw = maxSize; th = maxSize * h / w; }
            else { th = maxSize; tw = maxSize * w / h; }
        }
        tw &= ~1; th &= ~1; // encoders require even dimensions
        if (tw < 16) tw = 16;
        if (th < 16) th = 16;
        return new int[]{tw, th};
    }

    private static void setupEncoder(Display display, Point physical, OutputStream out, Looper looper) throws Exception {
        int[] sz = computeEncodeSize(physical.x, physical.y, optMaxSize);
        encWidth = sz[0]; encHeight = sz[1];

        String mime = "h265".equals(optCodec) ? MediaFormat.MIMETYPE_VIDEO_HEVC
                : "av1".equals(optCodec) ? MediaFormat.MIMETYPE_VIDEO_AV1
                : MediaFormat.MIMETYPE_VIDEO_AVC;
        int codecId = "h265".equals(optCodec) ? 2 : "av1".equals(optCodec) ? 3 : 1;
        MediaFormat format = MediaFormat.createVideoFormat(mime, encWidth, encHeight);
        format.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
        format.setInteger(MediaFormat.KEY_BIT_RATE, optBitrate);
        format.setInteger(MediaFormat.KEY_FRAME_RATE, optFps);
        // Emit a repeated frame at least every 100 ms even for a static
        // screen, so clients see liveness/first frame without input.
        try { format.setInteger("repeat-previous-frame-after", 100_000); } catch (Throwable ignored) {}
        // Low-latency: 1 means "low latency" on API>=26 (no B-frame reordering delay).
        try { format.setInteger("low-latency", 1); } catch (Throwable ignored) {}
        // Realtime priority (0 = realtime) and an explicit latency target of 0
        // frames: hints that make the encoder avoid buffering frames.
        try { format.setInteger(MediaFormat.KEY_PRIORITY, 0); } catch (Throwable ignored) {}
        try { format.setInteger("latency", 0); } catch (Throwable ignored) {}
        // Variant experiments for encode latency (measured via capture ts):
        // 1 = Baseline profile + VBR, 2 = CQ (constant quality).
        if (optEncVariant == 1) {
            // AVCProfileBaseline (1) + BITRATE_MODE_VBR (1), literal values
            // (some constants are absent from SDK stubs on certain APIs).
            try { format.setInteger(MediaFormat.KEY_PROFILE, 1); } catch (Throwable ignored) {}
            try { format.setInteger(MediaFormat.KEY_BITRATE_MODE, 1); } catch (Throwable ignored) {}
        } else if (optEncVariant == 2) {
            // BITRATE_MODE_CQ (0) + quality hint.
            try { format.setInteger(MediaFormat.KEY_BITRATE_MODE, 0); } catch (Throwable ignored) {}
            try { format.setInteger("quality", 85); } catch (Throwable ignored) {}
        }
        if (optKeyframeIntervalSec > 0) {
            format.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, optKeyframeIntervalSec);
        }
        // NOTE: profile/bitrate-mode keys are intentionally not forced: some
        // software encoders (emulator) stall with output on those combos.
        System.err.println("ac-server: encoder format " + format + " physical=" + physical.x + "x" + physical.y
                + " displayId=" + display.getDisplayId() + " name=" + display.getName());

        MediaCodec enc = MediaCodec.createEncoderByType(mime);
        // Is the low-latency feature actually supported by this encoder?
        try {
            MediaCodecInfo info = enc.getCodecInfo();
            boolean lowLat = false;
            MediaCodecInfo.CodecCapabilities caps = info.getCapabilitiesForType(mime);
            lowLat = caps.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency);
            if (!lowLatLogged) {
                lowLatLogged = true;
                System.err.println("ac-server: encoder " + info.getName()
                        + " lowLatencyFeature=" + lowLat);
            }
        } catch (Throwable t) {
            System.err.println("ac-server: could not query encoder features: " + t);
        }
        enc.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
        Surface surface = enc.createInputSurface();
        enc.start();
        encoder = enc;

        android.util.DisplayMetrics metrics = new android.util.DisplayMetrics();
        display.getMetrics(metrics);
        int dpi = metrics.densityDpi;
        Handler handler = looper != null ? new Handler(looper) : null;
        forceShellPackageName();
        try {
            virtualDisplay = displayManager.createVirtualDisplay(
                    "ac-mirror", encWidth, encHeight, dpi, surface,
                    16 /* VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR: mirror default display */,
                    new VirtualDisplay.Callback() {
                        @Override public void onPaused() {}
                        @Override public void onResumed() {}
                        @Override public void onStopped() {}
                    }, handler);
            if (virtualDisplay == null) {
                throw new IllegalStateException("createVirtualDisplay returned null (permission?)");
            }
        } catch (SecurityException se) {
            // Fallback for builds that reject the shell package for
            // DisplayManager: mirror via SurfaceControl directly.
            System.err.println("ac-server: DisplayManager rejected (" + se.getMessage()
                    + "), falling back to SurfaceControl");
            createDisplayViaSurfaceControl(surface);
        }
        sendDeviceInfo();
        // Config packet first (handshake / version check).
        byte[] cfg = new byte[15];
        cfg[0] = (byte) PROTOCOL_VERSION;
        cfg[1] = (byte) codecId;
        cfg[2] = (byte) (encWidth >>> 8); cfg[3] = (byte) encWidth;
        cfg[4] = (byte) (encHeight >>> 8); cfg[5] = (byte) encHeight;
        cfg[6] = (byte) (optFps >>> 8); cfg[7] = (byte) optFps;
        cfg[8] = (byte) (optBitrate >>> 24); cfg[9] = (byte) (optBitrate >>> 16);
        cfg[10] = (byte) (optBitrate >>> 8); cfg[11] = (byte) optBitrate;
        // bytes 12..14: padding reserved (payload must be exactly consumed fields)
        writeFrame(out, KIND_VIDEO_CONFIG, trimmedConfig(cfg));
        System.err.println("ac-server: capturing " + encWidth + "x" + encHeight + " @" + optFps + "fps codec=" + mime);
    }

    private static byte[] trimmedConfig(byte[] cfg15) {
        byte[] t = new byte[12];
        System.arraycopy(cfg15, 0, t, 0, 12);
        return t;
    }

    static Object surfaceDisplayToken;

    /** Find a static hidden method by name (signatures vary across API levels). */
    private static Method findStaticMethod(Class<?> cls, String name, int... preferredCounts)
            throws Exception {
        java.util.List<Method> candidates = new java.util.ArrayList<>();
        for (Method m : cls.getDeclaredMethods()) {
            if (m.getName().equals(name)
                    && java.lang.reflect.Modifier.isStatic(m.getModifiers())) {
                candidates.add(m);
            }
        }
        for (int count : preferredCounts) {
            for (Method m : candidates) {
                if (m.getParameterCount() == count) {
                    m.setAccessible(true);
                    return m;
                }
            }
        }
        throw new NoSuchMethodException(name + " on " + cls.getName()
                + " candidates=" + candidates.size());
    }

    private static Object[] fillArgs(Method m, Object... head) {
        int n = m.getParameterCount();
        Object[] args = new Object[n];
        Class<?>[] types = m.getParameterTypes();
        for (int i = 0; i < n; i++) {
            if (i < head.length) {
                args[i] = head[i];
            } else if (types[i] == boolean.class) {
                args[i] = false;
            } else if (types[i] == int.class) {
                args[i] = 0;
            } else {
                args[i] = null;
            }
        }
        return args;
    }

    /** Mirror the default display onto `surface` via hidden SurfaceControl APIs. */
    private static void createDisplayViaSurfaceControl(Surface surface) throws Exception {
        Class<?> sc = Class.forName("android.view.SurfaceControl");
        Method createDisplay = findStaticMethod(sc, "createDisplay", 2, 3, 4, 1);
        Object token = createDisplay.invoke(null, fillArgs(createDisplay, "ac-mirror", false));
        surfaceDisplayToken = token;
        Method setSurface = findStaticMethod(sc, "setDisplaySurface", 2);
        setSurface.invoke(null, fillArgs(setSurface, token, surface));
        Rect rect = new Rect(0, 0, encWidth, encHeight);
        Method setProjection = findStaticMethod(sc, "setDisplayProjection", 4, 5);
        setProjection.invoke(null, fillArgs(setProjection, token, 0 /* orientation */, rect, rect));
        Method setLayerStack = findStaticMethod(sc, "setDisplayLayerStack", 2, 3);
        setLayerStack.invoke(null, fillArgs(setLayerStack, token, 0 /* default layer stack */));
        System.err.println("ac-server: SurfaceControl display created");
    }

    private static void teardownCapture() {
        if (surfaceDisplayToken != null) {
            try {
                Class<?> sc = Class.forName("android.view.SurfaceControl");
                Method destroy = findStaticMethod(sc, "destroyDisplay", 1, 0);
                destroy.invoke(null, fillArgs(destroy, surfaceDisplayToken));
            } catch (Throwable ignored) {}
            surfaceDisplayToken = null;
        }
        try { if (virtualDisplay != null) virtualDisplay.release(); } catch (Throwable ignored) {}
        virtualDisplay = null;
        try { if (encoder != null) { encoder.stop(); encoder.release(); } } catch (Throwable ignored) {}
        encoder = null;
    }

    // ================= control =================

    private static void controlServerLoop() {
        LocalServerSocket server = null;
        try {
            server = new LocalServerSocket(CONTROL_SOCKET);
            System.err.println("ac-server: control socket listening");
            while (true) {
                LocalSocket socket = server.accept();
                System.err.println("ac-server: control client connected");
                controlOut = new BufferedOutputStream(socket.getOutputStream(), 8192);
                sendDeviceInfo();
                handleControlClient(socket);
                controlOut = null;
            }
        } catch (Throwable t) {
            log("control server", t);
        }
    }

    private static void handleControlClient(LocalSocket socket) throws IOException {
        InputStream in = new BufferedInputStream(socket.getInputStream(), 8192);
        DataInputStream din = new DataInputStream(in);
        while (true) {
            int kind;
            int len;
            try {
                kind = din.readUnsignedByte();
                len = din.readInt();
            } catch (EOFException e) {
                break;
            }
            if (len < 0 || len > MAX_PAYLOAD) break;
            byte[] p = new byte[len];
            din.readFully(p);
            try {
                handleControl(kind, p);
            } catch (Throwable t) {
                log("control msg kind=" + kind, t);
            }
        }
        System.err.println("ac-server: control client disconnected");
    }

    private static int be32(byte[] p, int o) {
        return ((p[o] & 0xff) << 24) | ((p[o+1] & 0xff) << 16) | ((p[o+2] & 0xff) << 8) | (p[o+3] & 0xff);
    }
    private static int be16(byte[] p, int o) {
        return ((p[o] & 0xff) << 8) | (p[o+1] & 0xff);
    }
    private static long be64(byte[] p, int o) {
        long v = 0;
        for (int i = 0; i < 8; i++) v = (v << 8) | (p[o+i] & 0xffL);
        return v;
    }

    private static float scaleCoord(int v, int from, int to) {
        if (from <= 0) return v;
        float r = (float) v * (float) to / (float) from;
        if (r < 0) r = 0;
        if (r > to - 1) r = to - 1;
        return r;
    }

    private static void handleControl(int kind, byte[] p) throws Exception {
        switch (kind) {
            case KIND_TOUCH: {
                if (p.length < 23) return;
                int actionByte = p[0] & 0xff;
                int x = be32(p, 5), y = be32(p, 9), dw = be32(p, 13), dh = be32(p, 17);
                int pressure = be16(p, 21);
                int vw = encWidth > 0 ? encWidth : dw;
                int vh = encHeight > 0 ? encHeight : dh;
                float fx = scaleCoord(x, dw, vw);
                float fy = scaleCoord(y, dh, vh);
                long now = SystemClock.uptimeMillis();
                int action;
                switch (actionByte) {
                    case 0: touchDownTime = now; action = MotionEvent.ACTION_DOWN; break;
                    case 1: action = MotionEvent.ACTION_UP; break;
                    case 2: action = MotionEvent.ACTION_MOVE; break;
                    default: action = MotionEvent.ACTION_CANCEL; break;
                }
                MotionEvent.PointerProperties[] props = {new MotionEvent.PointerProperties()};
                props[0].id = 0;
                props[0].toolType = MotionEvent.TOOL_TYPE_FINGER;
                MotionEvent.PointerCoords[] coords = {new MotionEvent.PointerCoords()};
                coords[0].x = fx; coords[0].y = fy;
                coords[0].pressure = pressure / 1000f;
                coords[0].setAxisValue(MotionEvent.AXIS_X, fx);
                coords[0].setAxisValue(MotionEvent.AXIS_Y, fy);
                MotionEvent ev = MotionEvent.obtain(touchDownTime, now, action, 1, props, coords,
                        0, 0, 1f, 1f, 0, 0, 0, 0);
                ev.setSource(android.view.InputDevice.SOURCE_TOUCHSCREEN);
                inject(ev);
                ev.recycle();
                break;
            }
            case KIND_KEY: {
                if (p.length < 9) return;
                int code = be32(p, 0);
                boolean down = p[4] == 0;
                int meta = be32(p, 5);
                long now = SystemClock.uptimeMillis();
                KeyEvent ev = new KeyEvent(now, now, down ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP,
                        code, 0, meta);
                ev.setSource(android.view.InputDevice.SOURCE_KEYBOARD);
                inject(ev);
                break;
            }
            case KIND_ANDROID_KEY: {
                if (p.length < 4) return;
                int code = be32(p, 0);
                long now = SystemClock.uptimeMillis();
                KeyEvent d = new KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, 0);
                KeyEvent u = new KeyEvent(now, now, KeyEvent.ACTION_UP, code, 0, 0);
                d.setSource(android.view.InputDevice.SOURCE_KEYBOARD);
                u.setSource(android.view.InputDevice.SOURCE_KEYBOARD);
                inject(d); inject(u);
                break;
            }
            case KIND_SCROLL: {
                if (p.length < 24) return;
                int x = be32(p, 0), y = be32(p, 4), dw = be32(p, 8), dh = be32(p, 12);
                int dxm = be32(p, 16), dym = be32(p, 20);
                int vw = encWidth > 0 ? encWidth : dw;
                int vh = encHeight > 0 ? encHeight : dh;
                float fx = scaleCoord(x, dw, vw);
                float fy = scaleCoord(y, dh, vh);
                long now = SystemClock.uptimeMillis();
                MotionEvent.PointerProperties[] props = {new MotionEvent.PointerProperties()};
                props[0].id = 0;
                props[0].toolType = MotionEvent.TOOL_TYPE_MOUSE;
                MotionEvent.PointerCoords[] coords = {new MotionEvent.PointerCoords()};
                coords[0].x = fx; coords[0].y = fy;
                coords[0].setAxisValue(MotionEvent.AXIS_VSCROLL, -dym / 1000f);
                coords[0].setAxisValue(MotionEvent.AXIS_HSCROLL, -dxm / 1000f);
                MotionEvent ev = MotionEvent.obtain(now, now, MotionEvent.ACTION_SCROLL, 1, props, coords,
                        0, 0, 1f, 1f, 0, 0, 0, 0);
                ev.setSource(android.view.InputDevice.SOURCE_MOUSE);
                inject(ev);
                ev.recycle();
                break;
            }
            case KIND_TEXT: {
                injectText(new String(p, "UTF-8"));
                break;
            }
            case KIND_CLIPBOARD_SET: {
                String text = new String(p, "UTF-8");
                try {
                    ClipboardManager cm = clipboardManager();
                    cm.setPrimaryClip(ClipData.newPlainText("ac", text));
                    lastClipboardSent = text;
                } catch (Throwable t) {
                    logOnce("clipboard set", t);
                    // Fallback: type the text (works where the clipboard
                    // service rejects the shell package).
                    injectText(text);
                }
                break;
            }
            case KIND_REQUEST_KEYFRAME: {
                MediaCodec enc = encoder;
                if (enc != null) {
                    // requestSyncFrame() is not in the public SDK stubs on all
                    // API levels; invoke reflectively when available.
                    try {
                        if (syncFrameMethod == null) {
                            syncFrameMethod = MediaCodec.class.getMethod("requestSyncFrame");
                        }
                        syncFrameMethod.invoke(enc);
                    } catch (Throwable ignored) {}
                }
                break;
            }
            case KIND_SET_CAPTURE_SIZE: {
                if (p.length < 4) return;
                optMaxSize = be16(p, 0);
                optFps = be16(p, 2);
                reconfigureRequested = true;
                break;
            }
            case KIND_PING: {
                if (p.length < 8) return;
                long clientNs = be64(p, 0);
                byte[] pong = new byte[16];
                for (int i = 0; i < 8; i++) {
                    pong[i] = (byte) (clientNs >>> (56 - 8 * i));
                    long sn = System.nanoTime();
                    pong[8 + i] = (byte) (sn >>> (56 - 8 * i));
                }
                writeControl(KIND_PONG, pong);
                break;
            }
            default:
                break;
        }
    }

    private static void injectText(String text) {
        KeyCharacterMap kcm = KeyCharacterMap.load(KeyCharacterMap.BUILT_IN_KEYBOARD);
        for (int i = 0; i < text.length(); ) {
            int cp = text.codePointAt(i);
            i += Character.charCount(cp);
            KeyEvent[] events = kcm.getEvents(new char[]{(char) cp});
            if (events != null) {
                for (KeyEvent e : events) {
                    e.setSource(android.view.InputDevice.SOURCE_KEYBOARD);
                    inject(e);
                }
            }
        }
    }

    private static void sendDeviceInfo() {
        OutputStream out = controlOut;
        if (out == null) return;
        try {
            String model = Build.MODEL == null ? "Android" : Build.MODEL;
            byte[] mb = model.getBytes("UTF-8");
            byte[] p = new byte[4 + mb.length + 8];
            p[0] = (byte) (mb.length >>> 24); p[1] = (byte) (mb.length >>> 16);
            p[2] = (byte) (mb.length >>> 8); p[3] = (byte) mb.length;
            System.arraycopy(mb, 0, p, 4, mb.length);
            int o = 4 + mb.length;
            int api = Build.VERSION.SDK_INT;
            p[o] = (byte) (api >>> 24); p[o+1] = (byte) (api >>> 16); p[o+2] = (byte) (api >>> 8); p[o+3] = (byte) api;
            p[o+4] = (byte) (encWidth >>> 8); p[o+5] = (byte) encWidth;
            p[o+6] = (byte) (encHeight >>> 8); p[o+7] = (byte) encHeight;
            writeFrame(out, KIND_DEVICE_INFO, p);
        } catch (Throwable t) { logOnce("device info", t); }
    }

    private static void clipboardPollLoop() {
        while (true) {
            try { Thread.sleep(700); } catch (InterruptedException ia) { return; }
            if (clipboardPollDead) return;
            OutputStream out = controlOut;
            if (out == null) continue;
            try {
                ClipboardManager cm = clipboardManager();
                ClipData clip = cm.getPrimaryClip();
                if (clip == null || clip.getItemCount() == 0) continue;
                CharSequence cs = clip.getItemAt(0).coerceToText(context);
                if (cs == null) continue;
                String text = cs.toString();
                if (!text.equals(lastClipboardSent)) {
                    lastClipboardSent = text;
                    writeControl(KIND_CLIPBOARD, text.getBytes("UTF-8"));
                }
            } catch (Throwable t) {
                clipboardPollDead = true;
                logOnce("clipboard poll disabled", t);
            }
        }
    }

    // ================= framing =================

    static synchronized void writeFrame(OutputStream out, int kind, byte[] payload) throws IOException {
        out.write(kind);
        out.write((payload.length >>> 24) & 0xff);
        out.write((payload.length >>> 16) & 0xff);
        out.write((payload.length >>> 8) & 0xff);
        out.write(payload.length & 0xff);
        out.write(payload);
        out.flush();
    }

    private static void writeControl(int kind, byte[] payload) throws IOException {
        OutputStream out = controlOut;
        if (out != null) {
            synchronized (Main.class) { writeFrame(out, kind, payload); }
        }
    }

    private static void closeQuietly(LocalSocket s) {
        try { if (s != null) s.close(); } catch (Throwable ignored) {}
    }

    private static ClipboardManager clipboardManagerCache;
    private static synchronized ClipboardManager clipboardManager() throws Exception {
        if (clipboardManagerCache == null) {
            clipboardManagerCache = createClipboardManager();
        }
        return clipboardManagerCache;
    }

    private static void log(String msg, Throwable t) {
        System.err.println("ac-server: " + msg + ": " + t);
        t.printStackTrace(System.err);
    }
}

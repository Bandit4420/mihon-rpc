package io.github.bandit4420.mihonrpc;

import android.accessibilityservice.AccessibilityService;
import android.content.Intent;
import android.os.Handler;
import android.os.Looper;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/** Watches Mihon's reader and hands the on-screen text to Rust. */
public class ReaderService extends AccessibilityService {
    private static final Set<String> PACKAGES = new HashSet<String>(Arrays.asList(
            "app.mihon", "app.mihon.debug", "app.mihon.foss", "eu.kanade.tachiyomi",
            "eu.kanade.tachiyomi.sy", "eu.kanade.tachiyomi.j2k", "app.komikku"));
    private static final long POLL_MS = 3000;
    private static final long AWAY_POLL_MS = 15000;
    // Misses before hiding, so pulling down the notification shade doesn't flicker.
    private static final int AWAY_AFTER = 3;
    private static final int MAX_DEPTH = 40;
    private static final int MAX_ITEMS = 100;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private boolean inReader;
    private int missed;

    private final Runnable poll = new Runnable() {
        @Override
        public void run() {
            if (!inReader) {
                return;
            }
            read();
            handler.postDelayed(this, missed > AWAY_AFTER ? AWAY_POLL_MS : POLL_MS);
        }
    };

    @Override
    protected void onServiceConnected() {
        Settings.apply(this);
    }

    @Override
    public void onAccessibilityEvent(AccessibilityEvent event) {
        CharSequence pkg = event.getPackageName();
        CharSequence cls = event.getClassName();
        if (pkg == null || cls == null || !PACKAGES.contains(pkg.toString())) {
            return;
        }
        String name = cls.toString();
        // Dialogs and popups report other class names; only activities matter.
        if (name.endsWith(".ReaderActivity")) {
            inReader = true;
            missed = 0;
            handler.removeCallbacks(poll);
            handler.postDelayed(poll, 500);
        } else if (name.endsWith("Activity") && inReader) {
            stop();
        }
    }

    private void read() {
        AccessibilityNodeInfo root = getRootInActiveWindow();
        CharSequence pkg = root == null ? null : root.getPackageName();
        if (pkg == null || !PACKAGES.contains(pkg.toString())) {
            // Another app or the lock screen: its contents are never read.
            missed++;
            if (missed == AWAY_AFTER) {
                Native.onPause();
            }
            return;
        }
        missed = 0;
        List<String> texts = new ArrayList<String>();
        List<String> descs = new ArrayList<String>();
        collect(root, texts, descs, 0);
        Native.onScreen(texts.toArray(new String[0]), descs.toArray(new String[0]));
    }

    private void collect(AccessibilityNodeInfo node, List<String> texts, List<String> descs, int depth) {
        if (node == null || depth > MAX_DEPTH || texts.size() + descs.size() >= MAX_ITEMS) {
            return;
        }
        if (node.isVisibleToUser()) {
            add(texts, node.getText());
            add(descs, node.getContentDescription());
        }
        for (int i = 0; i < node.getChildCount(); i++) {
            collect(node.getChild(i), texts, descs, depth + 1);
        }
    }

    private static void add(List<String> out, CharSequence s) {
        if (s != null && s.length() > 0) {
            out.add(s.toString());
        }
    }

    private void stop() {
        inReader = false;
        handler.removeCallbacks(poll);
        Native.onClose();
    }

    @Override
    public void onInterrupt() {}

    @Override
    public boolean onUnbind(Intent intent) {
        stop();
        return super.onUnbind(intent);
    }
}

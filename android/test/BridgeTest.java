package io.github.bandit4420.mihonrpc;

import java.io.InputStream;
import java.net.Socket;
import java.nio.file.Files;
import java.nio.file.Path;

/** Runs the Java <-> Rust bridge on a desktop JVM. See test/run.sh. */
public final class BridgeTest {
    public static void main(String[] args) throws Exception {
        Path dir = Files.createTempDirectory("mrpc-bridge");
        Native.configure(dir.toString(), "123", true);

        Native.onScreen(new String[] {"Chainsmoker Cat", "Chapter 30"}, new String[] {"Navigate up"});
        expect("Log in with Discord first");
        Native.onPause();
        expect("Not reading");
        Native.onClose();

        check(Native.beginLogin(dir.toString(), "").isEmpty(), "empty id is rejected");
        String url = Native.beginLogin(dir.toString(), "123");
        check(url.startsWith("https://discord.com/oauth2/authorize?"), url);
        check(url.contains("code_challenge_method=S256") && url.contains("client_id=123"), url);
        // A second tap must restart cleanly instead of failing on a busy port.
        check(Native.beginLogin(dir.toString(), "123").startsWith("https://"), "second login");

        new Socket("127.0.0.1", 8765).close();
        check(get("/favicon.ico").contains("400"), "favicon is ignored");
        check(get("/callback?code=abc&state=wrong").contains("200"), "callback answered");
        expect("Login failed: state mismatch");
        System.out.println("bridge OK");
    }

    private static String get(String path) throws Exception {
        try (Socket s = new Socket("127.0.0.1", 8765)) {
            s.getOutputStream().write(("GET " + path + " HTTP/1.1\r\n\r\n").getBytes("UTF-8"));
            InputStream in = s.getInputStream();
            byte[] buf = new byte[64];
            int n = in.read(buf);
            return new String(buf, 0, Math.max(n, 0), "UTF-8");
        }
    }

    private static void expect(String want) throws Exception {
        for (int i = 0; i < 100; i++) {
            if (Native.status().contains(want)) {
                return;
            }
            Thread.sleep(50);
        }
        throw new AssertionError("wanted '" + want + "', got '" + Native.status() + "'");
    }

    private static void check(boolean ok, String what) {
        if (!ok) {
            throw new AssertionError(what);
        }
    }
}

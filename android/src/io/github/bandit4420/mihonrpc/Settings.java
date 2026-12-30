package io.github.bandit4420.mihonrpc;

import android.content.Context;
import android.content.SharedPreferences;

final class Settings {
    static SharedPreferences prefs(Context c) {
        return c.getSharedPreferences("mihonrpc", Context.MODE_PRIVATE);
    }

    static String clientId(Context c) {
        return prefs(c).getString("client_id", "");
    }

    static boolean blockNsfw(Context c) {
        return prefs(c).getBoolean("block_nsfw", true);
    }

    static String dir(Context c) {
        return c.getFilesDir().getAbsolutePath();
    }

    static void apply(Context c) {
        Native.configure(dir(c), clientId(c), blockNsfw(c));
    }

    private Settings() {}
}

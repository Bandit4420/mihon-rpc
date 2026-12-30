package io.github.bandit4420.mihonrpc;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings.Secure;
import android.text.InputType;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

public class MainActivity extends Activity {
    private final Handler handler = new Handler(Looper.getMainLooper());
    private LinearLayout page;
    private EditText clientId;
    private EditText pasted;
    private CheckBox blockNsfw;
    private TextView status;

    private final Runnable refresh = new Runnable() {
        @Override
        public void run() {
            String s = Native.status();
            String service = serviceEnabled()
                    ? "Accessibility: on"
                    : "Accessibility: OFF (step 1)";
            status.setText(s == null || s.isEmpty() ? service : service + "\n" + s);
            handler.postDelayed(this, 1000);
        }
    };

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        int pad = (int) (20 * getResources().getDisplayMetrics().density);
        page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        page.setPadding(pad, pad, pad, pad);

        status = text("");
        text("\n1. Allow Mihon RPC to read Mihon's screen");
        button("Open accessibility settings", new View.OnClickListener() {
            @Override
            public void onClick(View v) {
                open(new Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS));
            }
        });

        text("\n2. Discord application ID");
        clientId = field("Application ID", InputType.TYPE_CLASS_NUMBER);
        clientId.setText(Settings.clientId(this));
        blockNsfw = new CheckBox(this);
        blockNsfw.setText("Hide adult titles");
        blockNsfw.setChecked(Settings.blockNsfw(this));
        add(blockNsfw);
        button("Save", new View.OnClickListener() {
            @Override
            public void onClick(View v) {
                save();
            }
        });

        text("\n3. Connect your account");
        button("Log in with Discord", new View.OnClickListener() {
            @Override
            public void onClick(View v) {
                save();
                String url = Native.beginLogin(
                        Settings.dir(MainActivity.this), Settings.clientId(MainActivity.this));
                if (url != null && !url.isEmpty()) {
                    open(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
                }
            }
        });
        text("If the browser ends on a page that won't load, copy its address and paste it here:");
        pasted = field("http://127.0.0.1:8765/callback?code=...",
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        button("Finish login", new View.OnClickListener() {
            @Override
            public void onClick(View v) {
                Native.finishLogin(pasted.getText().toString());
            }
        });

        ScrollView scroll = new ScrollView(this);
        scroll.setFitsSystemWindows(true);
        scroll.addView(page);
        setContentView(scroll);
        Settings.apply(this);
    }

    @Override
    protected void onResume() {
        super.onResume();
        handler.post(refresh);
    }

    @Override
    protected void onPause() {
        handler.removeCallbacks(refresh);
        super.onPause();
    }

    private void save() {
        Settings.prefs(this).edit()
                .putString("client_id", clientId.getText().toString().trim())
                .putBoolean("block_nsfw", blockNsfw.isChecked())
                .apply();
        Settings.apply(this);
    }

    private boolean serviceEnabled() {
        String on = Secure.getString(getContentResolver(), Secure.ENABLED_ACCESSIBILITY_SERVICES);
        return on != null && on.contains(getPackageName() + "/");
    }

    private void open(Intent intent) {
        try {
            startActivity(intent);
        } catch (ActivityNotFoundException e) {
            status.setText("No app can open this: " + e.getMessage());
        }
    }

    private void add(View v) {
        page.addView(v, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
    }

    private TextView text(String s) {
        TextView v = new TextView(this);
        v.setText(s);
        v.setTextSize(16);
        add(v);
        return v;
    }

    private EditText field(String hint, int type) {
        EditText v = new EditText(this);
        v.setHint(hint);
        v.setInputType(type);
        v.setSingleLine(true);
        add(v);
        return v;
    }

    private void button(String label, View.OnClickListener onClick) {
        Button v = new Button(this);
        v.setText(label);
        v.setOnClickListener(onClick);
        add(v);
    }
}

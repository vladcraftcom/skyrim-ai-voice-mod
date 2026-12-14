package com.skyrimai.companion;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Skyrim AI Companion — Native Android Live Event Stream & Knowledge Graph Dashboard (M15-3, journal#308).
 *
 * Connects to the local Rust Sidecar over ADB reverse (`adb reverse tcp:17421 tcp:17421` -> http://127.0.0.1:17421)
 * or LAN IP. Displays 100% of unfiltered live events (including routine [SAW]/[HEARD] perception updates
 * filtered out of Skyrim's native HUD), plus an embedded interactive Knowledge Graph & AI Observability view.
 */
public class MainActivity extends Activity {
    private static final String TAG = "SkyrimAICompanion";
    private static final String PREFS = "skyrim_ai_companion_prefs";
    private static final String KEY_BASE_URL = "sidecar_base_url";
    private static final String DEFAULT_BASE_URL = "http://127.0.0.1:17421";

    private static final int BG_DARK = Color.parseColor("#0D1117");
    private static final int BG_CARD = Color.parseColor("#161B22");
    private static final int BG_HEADER = Color.parseColor("#11161D");
    private static final int BORDER_SUBTLE = Color.parseColor("#2A323D");
    private static final int TEXT_PRIMARY = Color.parseColor("#E6EDF3");
    private static final int TEXT_MUTED = Color.parseColor("#8B949E");
    private static final int ACCENT_BLUE = Color.parseColor("#58A6FF");
    private static final int ACCENT_GREEN = Color.parseColor("#3FB950");
    private static final int ACCENT_AMBER = Color.parseColor("#D29922");

    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final ExecutorService executor = Executors.newCachedThreadPool();
    private final AtomicBoolean sseRunning = new AtomicBoolean(false);
    private volatile HttpURLConnection activeSseConn = null;

    private final List<EventItem> allEvents = new ArrayList<>();
    private final List<EventItem> filteredEvents = new ArrayList<>();
    private final Set<String> seenIds = new HashSet<>();
    private String activeFilter = "ALL";
    private String baseUrl = DEFAULT_BASE_URL;

    private TextView statusBadge;
    private TextView countBadge;
    private EventAdapter eventAdapter;
    private ListView feedListView;
    private WebView graphWebView;
    private LinearLayout feedContainer;
    private LinearLayout graphContainer;
    private LinearLayout controlsContainer;
    private TextView consequencesText;
    private Button tabFeedBtn;
    private Button tabGraphBtn;
    private Button tabControlsBtn;

    static class EventItem {
        final String id;
        final String category;
        final String summary;
        final String detail;
        final String timestamp;
        final boolean hudRouted;

        EventItem(String id, String category, String summary, String detail, String timestamp, boolean hudRouted) {
            this.id = id;
            this.category = category;
            this.summary = summary;
            this.detail = detail;
            this.timestamp = timestamp;
            this.hudRouted = hudRouted;
        }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        SharedPreferences prefs = getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        baseUrl = prefs.getString(KEY_BASE_URL, DEFAULT_BASE_URL);

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(BG_DARK);
        root.setFitsSystemWindows(true);

        root.addView(buildHeader());
        root.addView(buildTabBar());

        FrameLayout contentFrame = new FrameLayout(this);
        LinearLayout.LayoutParams frameLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1.0f);
        contentFrame.setLayoutParams(frameLp);

        feedContainer = buildFeedTab();
        graphContainer = buildGraphTab();
        controlsContainer = buildControlsTab();

        contentFrame.addView(feedContainer);
        contentFrame.addView(graphContainer);
        contentFrame.addView(controlsContainer);
        root.addView(contentFrame);

        setContentView(root);
        selectTab(0);
        startLiveStream();
    }

    private View buildHeader() {
        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setBackgroundColor(BG_HEADER);
        header.setGravity(Gravity.CENTER_VERTICAL);
        int p = dp(12);
        header.setPadding(p, dp(10), p, dp(10));

        LinearLayout titleCol = new LinearLayout(this);
        titleCol.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams titleLp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f);
        titleCol.setLayoutParams(titleLp);

        TextView title = new TextView(this);
        title.setText("Skyrim AI Companion");
        title.setTextColor(TEXT_PRIMARY);
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 17);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        titleCol.addView(title);

        statusBadge = new TextView(this);
        statusBadge.setText("CONNECTING • " + baseUrl);
        statusBadge.setTextColor(ACCENT_AMBER);
        statusBadge.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11);
        titleCol.addView(statusBadge);

        header.addView(titleCol);

        countBadge = new TextView(this);
        countBadge.setText("0 events");
        countBadge.setTextColor(TEXT_MUTED);
        countBadge.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        countBadge.setPadding(dp(8), dp(4), dp(8), dp(4));
        header.addView(countBadge);

        Button settingsBtn = makeSmallButton("URL");
        settingsBtn.setOnClickListener(v -> showUrlDialog());
        header.addView(settingsBtn);

        return header;
    }

    private View buildTabBar() {
        LinearLayout bar = new LinearLayout(this);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        bar.setBackgroundColor(BG_CARD);
        bar.setPadding(dp(8), dp(6), dp(8), dp(6));

        tabFeedBtn = makeTabButton("Live Feed");
        tabGraphBtn = makeTabButton("Knowledge Graph");
        tabControlsBtn = makeTabButton("Consequences");

        tabFeedBtn.setOnClickListener(v -> selectTab(0));
        tabGraphBtn.setOnClickListener(v -> selectTab(1));
        tabControlsBtn.setOnClickListener(v -> selectTab(2));

        bar.addView(tabFeedBtn);
        bar.addView(tabGraphBtn);
        bar.addView(tabControlsBtn);
        return bar;
    }

    private LinearLayout buildFeedTab() {
        LinearLayout container = new LinearLayout(this);
        container.setOrientation(LinearLayout.VERTICAL);
        container.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        HorizontalScrollView chipsScroll = new HorizontalScrollView(this);
        chipsScroll.setHorizontalScrollBarEnabled(false);
        LinearLayout chipsRow = new LinearLayout(this);
        chipsRow.setOrientation(LinearLayout.HORIZONTAL);
        chipsRow.setPadding(dp(8), dp(6), dp(8), dp(6));

        String[] filters = {"ALL", "HIGH-SIGNAL", "SAW/HEARD", "WORLD", "MEMORY/REL", "COMBAT"};
        for (String f : filters) {
            Button chip = makeSmallButton(f);
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            lp.setMargins(0, 0, dp(6), 0);
            chip.setLayoutParams(lp);
            chip.setOnClickListener(v -> {
                activeFilter = f;
                applyFilter();
                Toast.makeText(this, "Filter: " + f, Toast.LENGTH_SHORT).show();
            });
            chipsRow.addView(chip);
        }
        chipsScroll.addView(chipsRow);
        container.addView(chipsScroll);

        feedListView = new ListView(this);
        feedListView.setDivider(null);
        feedListView.setDividerHeight(dp(6));
        feedListView.setPadding(dp(8), dp(4), dp(8), dp(8));
        feedListView.setClipToPadding(false);
        eventAdapter = new EventAdapter();
        feedListView.setAdapter(eventAdapter);
        container.addView(feedListView, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1.0f));

        return container;
    }

    private LinearLayout buildGraphTab() {
        LinearLayout container = new LinearLayout(this);
        container.setOrientation(LinearLayout.VERTICAL);
        container.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        LinearLayout toolbar = new LinearLayout(this);
        toolbar.setOrientation(LinearLayout.HORIZONTAL);
        toolbar.setPadding(dp(8), dp(6), dp(8), dp(6));
        toolbar.setBackgroundColor(BG_HEADER);

        TextView label = new TextView(this);
        label.setText("Live Knowledge Graph & Observability");
        label.setTextColor(TEXT_MUTED);
        label.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        toolbar.addView(label, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

        Button reloadBtn = makeSmallButton("Reload");
        reloadBtn.setOnClickListener(v -> graphWebView.loadUrl(baseUrl + "/"));
        toolbar.addView(reloadBtn);
        container.addView(toolbar);

        graphWebView = new WebView(this);
        graphWebView.setBackgroundColor(BG_DARK);
        WebSettings ws = graphWebView.getSettings();
        ws.setJavaScriptEnabled(true);
        ws.setDomStorageEnabled(true);
        ws.setBuiltInZoomControls(true);
        ws.setDisplayZoomControls(false);
        ws.setLoadWithOverviewMode(true);
        ws.setUseWideViewPort(true);
        graphWebView.setWebViewClient(new WebViewClient());
        container.addView(graphWebView, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1.0f));

        return container;
    }

    private LinearLayout buildControlsTab() {
        LinearLayout container = new LinearLayout(this);
        container.setOrientation(LinearLayout.VERTICAL);
        container.setPadding(dp(12), dp(12), dp(12), dp(12));
        container.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        LinearLayout btnRow = new LinearLayout(this);
        btnRow.setOrientation(LinearLayout.HORIZONTAL);

        Button simTickBtn = makeActionButton("Trigger World Tick", ACCENT_BLUE);
        simTickBtn.setOnClickListener(v -> postSidecar("/api/world-sim/tick", "{}"));
        btnRow.addView(simTickBtn, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

        View spacer = new View(this);
        btnRow.addView(spacer, new LinearLayout.LayoutParams(dp(8), 1));

        Button conseqBtn = makeActionButton("Forge Consequence", Color.parseColor("#A371F7"));
        conseqBtn.setOnClickListener(v -> postSidecar(
                "/api/world-sim/consequence",
                "{\"template_id\":\"legendary_blade_forged\"}"));
        btnRow.addView(conseqBtn, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

        container.addView(btnRow);

        Button refreshBtn = makeSmallButton("Refresh Consequences");
        LinearLayout.LayoutParams rlp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        rlp.setMargins(0, dp(10), 0, dp(10));
        refreshBtn.setLayoutParams(rlp);
        refreshBtn.setOnClickListener(v -> fetchConsequences());
        container.addView(refreshBtn);

        consequencesText = new TextView(this);
        consequencesText.setText("Tap 'Forge Consequence' or 'Refresh Consequences' to inspect active world consequences.");
        consequencesText.setTextColor(TEXT_PRIMARY);
        consequencesText.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        consequencesText.setPadding(dp(10), dp(10), dp(10), dp(10));
        consequencesText.setBackground(makeRoundedBg(BG_CARD, BORDER_SUBTLE, dp(8)));
        container.addView(consequencesText, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1.0f));

        return container;
    }

    private void selectTab(int index) {
        feedContainer.setVisibility(index == 0 ? View.VISIBLE : View.GONE);
        graphContainer.setVisibility(index == 1 ? View.VISIBLE : View.GONE);
        controlsContainer.setVisibility(index == 2 ? View.VISIBLE : View.GONE);

        styleTabButton(tabFeedBtn, index == 0);
        styleTabButton(tabGraphBtn, index == 1);
        styleTabButton(tabControlsBtn, index == 2);

        if (index == 1 && TextUtils.isEmpty(graphWebView.getUrl())) {
            graphWebView.loadUrl(baseUrl + "/");
        }
        if (index == 2) {
            fetchConsequences();
        }
    }

    private void startLiveStream() {
        stopLiveStream();
        sseRunning.set(true);

        // 1. Initial journal backfill from GET /api/journal
        executor.execute(() -> {
            try {
                URL url = new URL(baseUrl + "/api/journal");
                HttpURLConnection conn = (HttpURLConnection) url.openConnection();
                conn.setConnectTimeout(4000);
                conn.setReadTimeout(6000);
                if (conn.getResponseCode() == 200) {
                    StringBuilder sb = new StringBuilder();
                    try (BufferedReader br = new BufferedReader(
                            new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8))) {
                        String line;
                        while ((line = br.readLine()) != null) sb.append(line);
                    }
                    JSONArray arr = new JSONArray(sb.toString());
                    List<EventItem> batch = new ArrayList<>();
                    for (int i = 0; i < arr.length(); i++) {
                        EventItem item = parseJournalEntry(arr.getJSONObject(i));
                        if (item != null) batch.add(item);
                    }
                    mainHandler.post(() -> {
                        for (EventItem item : batch) {
                            addEventUi(item);
                        }
                        applyFilter();
                    });
                }
                conn.disconnect();
            } catch (Exception e) {
                Log.w(TAG, "Initial journal fetch failed: " + e.getMessage());
            }
        });

        // 2. Persistent SSE stream from GET /api/events/stream
        executor.execute(() -> {
            while (sseRunning.get()) {
                try {
                    URL url = new URL(baseUrl + "/api/events/stream");
                    HttpURLConnection conn = (HttpURLConnection) url.openConnection();
                    activeSseConn = conn;
                    conn.setConnectTimeout(5000);
                    conn.setReadTimeout(0);
                    conn.setRequestProperty("Accept", "text/event-stream");
                    int code = conn.getResponseCode();
                    if (code == 200) {
                        mainHandler.post(() -> {
                            statusBadge.setText("LIVE SSE • " + baseUrl);
                            statusBadge.setTextColor(ACCENT_GREEN);
                        });
                        try (BufferedReader br = new BufferedReader(
                                new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8))) {
                            String line;
                            while (sseRunning.get() && (line = br.readLine()) != null) {
                                if (line.startsWith("data:")) {
                                    String data = line.substring(5).trim();
                                    if (!data.isEmpty() && data.startsWith("{")) {
                                        try {
                                            EventItem item = parseJournalEntry(new JSONObject(data));
                                            if (item != null) {
                                                mainHandler.post(() -> {
                                                    addEventUi(item);
                                                    applyFilter();
                                                });
                                            }
                                        } catch (Exception parseEx) {
                                            Log.w(TAG, "SSE JSON parse skip: " + parseEx.getMessage());
                                        }
                                    }
                                }
                            }
                        }
                    }
                    conn.disconnect();
                } catch (Exception e) {
                    if (sseRunning.get()) {
                        mainHandler.post(() -> {
                            statusBadge.setText("RECONNECTING • " + baseUrl);
                            statusBadge.setTextColor(ACCENT_AMBER);
                        });
                        try {
                            Thread.sleep(2000);
                        } catch (InterruptedException ignored) {
                            break;
                        }
                    }
                }
            }
        });
    }

    private void stopLiveStream() {
        sseRunning.set(false);
        HttpURLConnection conn = activeSseConn;
        if (conn != null) {
            try {
                conn.disconnect();
            } catch (Exception ignored) {
            }
            activeSseConn = null;
        }
    }

    private EventItem parseJournalEntry(JSONObject obj) {
        String id = obj.optString("id", String.valueOf(System.nanoTime()));
        String kind = obj.optString("kind", "event");
        String summary = obj.optString("summary", "");
        String ts = obj.optString("timestamp", "");
        if (ts.length() >= 19) {
            ts = ts.substring(11, 19);
        }
        JSONObject payload = obj.optJSONObject("payload");
        String category = kind;
        if (category.startsWith("overlay_")) {
            category = category.substring("overlay_".length());
        }
        String detail = "";
        boolean hudRouted = true;
        if (payload != null) {
            if (payload.has("category")) {
                category = payload.optString("category", category);
            }
            detail = payload.optString("detail", "");
            if (payload.has("hud_routed")) {
                hudRouted = payload.optBoolean("hud_routed", true);
            }
        }
        return new EventItem(id, category.toUpperCase(Locale.US), summary, detail, ts, hudRouted);
    }

    private void addEventUi(EventItem item) {
        if (!seenIds.add(item.id)) return;
        allEvents.add(0, item);
        if (allEvents.size() > 300) {
            allEvents.remove(allEvents.size() - 1);
        }
        countBadge.setText(allEvents.size() + " events");
    }

    private void applyFilter() {
        filteredEvents.clear();
        for (EventItem item : allEvents) {
            String c = item.category;
            boolean keep;
            switch (activeFilter) {
                case "HIGH-SIGNAL":
                    keep = item.hudRouted;
                    break;
                case "SAW/HEARD":
                    keep = c.equals("SAW") || c.equals("HEARD");
                    break;
                case "WORLD":
                    keep = c.equals("WORLD") || c.equals("CONSEQUENCE") || c.equals("RUMOR") || c.equals("LIFE");
                    break;
                case "MEMORY/REL":
                    keep = c.equals("MEMORY") || c.equals("RELATIONSHIP") || c.equals("WORLDVIEW") || c.contains("MEMORY");
                    break;
                case "COMBAT":
                    keep = c.equals("DEATH") || c.equals("ASSAULT") || c.equals("CRIME") || c.equals("TRIGGER");
                    break;
                default:
                    keep = true;
                    break;
            }
            if (keep) filteredEvents.add(item);
        }
        eventAdapter.notifyDataSetChanged();
    }

    private void postSidecar(String path, String jsonBody) {
        executor.execute(() -> {
            try {
                URL url = new URL(baseUrl + path);
                HttpURLConnection conn = (HttpURLConnection) url.openConnection();
                conn.setRequestMethod("POST");
                conn.setRequestProperty("Content-Type", "application/json");
                conn.setDoOutput(true);
                conn.setConnectTimeout(4000);
                conn.setReadTimeout(8000);
                try (OutputStream os = conn.getOutputStream()) {
                    os.write(jsonBody.getBytes(StandardCharsets.UTF_8));
                }
                int code = conn.getResponseCode();
                conn.disconnect();
                mainHandler.post(() -> {
                    Toast.makeText(this, path + " -> HTTP " + code, Toast.LENGTH_SHORT).show();
                    fetchConsequences();
                });
            } catch (Exception e) {
                mainHandler.post(() -> Toast.makeText(this, "Error: " + e.getMessage(), Toast.LENGTH_SHORT).show());
            }
        });
    }

    private void fetchConsequences() {
        executor.execute(() -> {
            try {
                URL url = new URL(baseUrl + "/api/world-sim/consequences");
                HttpURLConnection conn = (HttpURLConnection) url.openConnection();
                conn.setConnectTimeout(4000);
                conn.setReadTimeout(5000);
                if (conn.getResponseCode() == 200) {
                    StringBuilder sb = new StringBuilder();
                    try (BufferedReader br = new BufferedReader(
                            new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8))) {
                        String line;
                        while ((line = br.readLine()) != null) sb.append(line);
                    }
                    JSONObject root = new JSONObject(sb.toString());
                    JSONObject dir = root.optJSONObject("director");
                    JSONArray arr = root.optJSONArray("consequences");
                    StringBuilder out = new StringBuilder();
                    if (dir != null) {
                        JSONObject pol = dir.optJSONObject("policy");
                        boolean enabled = pol != null && pol.optBoolean("enabled", true);
                        boolean useLlm = pol != null && pol.optBoolean("use_llm", true);
                        long cd = pol != null ? pol.optLong("cooldown_secs", 45) : 45;
                        int total = dir.optInt("total_generated", 0);
                        int llmCount = dir.optInt("llm_generated", 0);
                        out.append("AUTO-DIRECTOR: ").append(enabled ? "ON" : "OFF")
                           .append(" • ").append(useLlm ? "LLM" : "TEMPLATE")
                           .append(" • cooldown ").append(cd).append("s")
                           .append(" • ").append(total).append(" total (").append(llmCount).append(" AI)\n")
                           .append("────────────────────────────────\n\n");
                    }
                    if (arr == null || arr.length() == 0) {
                        out.append("No world consequences generated yet.\nTap 'Forge Consequence' above or wait for a high-significance WorldSim event!");
                    } else {
                        for (int i = 0; i < arr.length(); i++) {
                            JSONObject p = arr.getJSONObject(i);
                            String modeBadge = p.optBoolean("generated_by_llm", false)
                                    ? "[AI-GENERATED]" : "[TEMPLATE]";
                            out.append("• ").append(modeBadge).append(" [")
                               .append(p.optString("location_name")).append("] ")
                               .append(p.optString("aftermath_summary")).append("\n");
                            JSONObject item = p.optJSONObject("custom_item");
                            if (item != null) {
                                out.append("   ⚔ Legendary Item: ").append(item.optString("custom_name"))
                                   .append(" (").append(item.optString("base_form_id")).append(")\n");
                            }
                            JSONObject courier = p.optJSONObject("courier_contract");
                            if (courier != null) {
                                out.append("   ✉ Courier: ").append(courier.optString("title"))
                                   .append(" (").append(courier.optInt("reward_gold")).append("g)\n");
                            }
                            out.append("\n");
                        }
                    }
                    final String text = out.toString();
                    mainHandler.post(() -> consequencesText.setText(text));
                }
                conn.disconnect();
            } catch (Exception e) {
                mainHandler.post(() -> consequencesText.setText("Could not reach sidecar: " + e.getMessage()));
            }
        });
    }

    private void showUrlDialog() {
        EditText input = new EditText(this);
        input.setText(baseUrl);
        input.setSingleLine(true);
        new AlertDialog.Builder(this)
                .setTitle("Sidecar URL")
                .setMessage("Default http://127.0.0.1:17421 works over ADB reverse (adb reverse tcp:17421 tcp:17421).")
                .setView(input)
                .setPositiveButton("Connect", (d, w) -> {
                    String next = input.getText().toString().trim();
                    if (next.endsWith("/")) next = next.substring(0, next.length() - 1);
                    if (!next.isEmpty()) {
                        baseUrl = next;
                        getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                                .edit().putString(KEY_BASE_URL, baseUrl).apply();
                        allEvents.clear();
                        seenIds.clear();
                        applyFilter();
                        startLiveStream();
                        if (!TextUtils.isEmpty(graphWebView.getUrl())) {
                            graphWebView.loadUrl(baseUrl + "/");
                        }
                    }
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private class EventAdapter extends BaseAdapter {
        @Override
        public int getCount() {
            return filteredEvents.size();
        }

        @Override
        public Object getItem(int position) {
            return filteredEvents.get(position);
        }

        @Override
        public long getItemId(int position) {
            return position;
        }

        @Override
        public View getView(int position, View convertView, ViewGroup parent) {
            EventItem item = filteredEvents.get(position);
            LinearLayout card = new LinearLayout(MainActivity.this);
            card.setOrientation(LinearLayout.VERTICAL);
            card.setBackground(makeRoundedBg(BG_CARD, BORDER_SUBTLE, dp(8)));
            card.setPadding(dp(10), dp(8), dp(10), dp(8));

            LinearLayout topRow = new LinearLayout(MainActivity.this);
            topRow.setOrientation(LinearLayout.HORIZONTAL);
            topRow.setGravity(Gravity.CENTER_VERTICAL);

            TextView badge = new TextView(MainActivity.this);
            badge.setText(item.category);
            badge.setTextColor(Color.WHITE);
            badge.setTextSize(TypedValue.COMPLEX_UNIT_SP, 10);
            badge.setTypeface(Typeface.DEFAULT_BOLD);
            badge.setPadding(dp(6), dp(2), dp(6), dp(2));
            badge.setBackground(makeRoundedBg(categoryColor(item.category), Color.TRANSPARENT, dp(4)));
            topRow.addView(badge);

            TextView routeTag = new TextView(MainActivity.this);
            routeTag.setText(item.hudRouted ? "  HUD + Mobile" : "  Mobile Only");
            routeTag.setTextColor(item.hudRouted ? ACCENT_GREEN : TEXT_MUTED);
            routeTag.setTextSize(TypedValue.COMPLEX_UNIT_SP, 10);
            topRow.addView(routeTag, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

            TextView ts = new TextView(MainActivity.this);
            ts.setText(item.timestamp);
            ts.setTextColor(TEXT_MUTED);
            ts.setTextSize(TypedValue.COMPLEX_UNIT_SP, 10);
            topRow.addView(ts);

            card.addView(topRow);

            TextView summary = new TextView(MainActivity.this);
            summary.setText(item.summary);
            summary.setTextColor(TEXT_PRIMARY);
            summary.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
            summary.setPadding(0, dp(4), 0, 0);
            card.addView(summary);

            if (!item.detail.isEmpty()) {
                TextView detail = new TextView(MainActivity.this);
                detail.setText(item.detail);
                detail.setTextColor(TEXT_MUTED);
                detail.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11);
                detail.setPadding(0, dp(2), 0, 0);
                card.addView(detail);
            }

            return card;
        }
    }

    private int categoryColor(String cat) {
        switch (cat) {
            case "DEATH": return Color.parseColor("#DA3633");
            case "ASSAULT": return Color.parseColor("#F0883E");
            case "CRIME": return Color.parseColor("#E3B341");
            case "TRIGGER": return Color.parseColor("#D29922");
            case "WORLD": return Color.parseColor("#1F6FEB");
            case "CONSEQUENCE": return Color.parseColor("#8957E5");
            case "MEMORY": return Color.parseColor("#A371F7");
            case "RELATIONSHIP": return Color.parseColor("#DB61A2");
            case "BANTER": return Color.parseColor("#238636");
            case "WORLDVIEW": return Color.parseColor("#2EA043");
            case "SAW": return Color.parseColor("#484F58");
            case "HEARD": return Color.parseColor("#3B4D6B");
            default: return Color.parseColor("#30363D");
        }
    }

    private Button makeTabButton(String label) {
        Button b = new Button(this);
        b.setText(label);
        b.setAllCaps(false);
        b.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, dp(36), 1.0f);
        lp.setMargins(dp(3), 0, dp(3), 0);
        b.setLayoutParams(lp);
        return b;
    }

    private void styleTabButton(Button b, boolean active) {
        b.setTextColor(active ? Color.WHITE : TEXT_MUTED);
        b.setBackground(makeRoundedBg(active ? ACCENT_BLUE : BG_DARK, BORDER_SUBTLE, dp(6)));
    }

    private Button makeSmallButton(String label) {
        Button b = new Button(this);
        b.setText(label);
        b.setAllCaps(false);
        b.setTextColor(TEXT_PRIMARY);
        b.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11);
        b.setPadding(dp(10), dp(4), dp(10), dp(4));
        b.setMinHeight(dp(30));
        b.setMinimumHeight(dp(30));
        b.setMinWidth(0);
        b.setMinimumWidth(0);
        b.setBackground(makeRoundedBg(BG_CARD, BORDER_SUBTLE, dp(6)));
        return b;
    }

    private Button makeActionButton(String label, int color) {
        Button b = new Button(this);
        b.setText(label);
        b.setAllCaps(false);
        b.setTextColor(Color.WHITE);
        b.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        b.setTypeface(Typeface.DEFAULT_BOLD);
        b.setBackground(makeRoundedBg(color, Color.TRANSPARENT, dp(8)));
        return b;
    }

    private GradientDrawable makeRoundedBg(int fillColor, int strokeColor, int radiusPx) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(fillColor);
        if (strokeColor != Color.TRANSPARENT) {
            d.setStroke(1, strokeColor);
        }
        d.setCornerRadius(radiusPx);
        return d;
    }

    private int dp(int v) {
        return Math.round(TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_DIP, v, getResources().getDisplayMetrics()));
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        stopLiveStream();
        executor.shutdownNow();
    }
}

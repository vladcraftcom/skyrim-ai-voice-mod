package com.skyrimai.companion;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.os.Build;
import android.speech.RecognitionListener;
import android.speech.RecognizerIntent;
import android.speech.SpeechRecognizer;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.speech.tts.Voice;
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
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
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
    private TextView costBadge;
    private double gptInitialBalanceUsd = 20.83;
    private double lastEstimatedUsd = 0.0;
    private int lastTotalCalls = 0;
    private long lastTotalTokens = 0;
    private String lastActiveModel = "gpt";
    private EventAdapter eventAdapter;
    private ListView feedListView;
    private WebView graphWebView;
    private LinearLayout feedContainer;
    private LinearLayout graphContainer;
    private LinearLayout controlsContainer;
    private LinearLayout chatContainer;
    private LinearLayout actionsContainer;
    private WebView actionsWebView;
    private int currentTabIndex = 0;
    private TextView cadenceStatusText;
    private TextView consequencesText;
    private Button tabFeedBtn;
    private Button tabGraphBtn;
    private Button tabControlsBtn;
    private Button tabChatBtn;
    private Button tabActionsBtn;

    // M28-4 (journal#524, #525, #531): Telegram-style NPC Chat + Google STT + Google Neural TTS Bridge.
    private static final int REQ_RECORD_AUDIO = 2801;
    private final List<ChatItem> chatMessages = new ArrayList<>();
    private ChatAdapter chatAdapter;
    private ListView chatListView;
    private TextView chatNpcHeader;
    private TextView chatSubHeader;
    private EditText chatInput;
    private Button chatSendBtn;
    private Button chatMicBtn;
    private String activeChatNpcId = "";
    private String activeChatNpcName = "No active dialogue";
    private String activeChatLocation = "";
    private boolean activeChatOpen = false;
    private String publicLocation = "skyrim";
    private int publicNearbyCount = 0;
    private boolean sttListening = false;
    private boolean manualMicActive = false;
    private final StringBuilder voiceDraftBuffer = new StringBuilder();
    private String latestPartialSpeech = "";
    private SpeechRecognizer speechRecognizer;
    private TextToSpeech ttsEngine;
    private volatile boolean ttsReady = false;
    private final Map<String, File> pendingTtsFiles = new ConcurrentHashMap<>();

    static class ChatItem {
        final String id;
        final String sender;
        final String senderName;
        final String text;
        final String mode;
        final boolean hasAudio;
        final String timestamp;

        ChatItem(String id, String sender, String senderName, String text, String mode, boolean hasAudio, String timestamp) {
            this.id = id;
            this.sender = sender;
            this.senderName = senderName;
            this.text = text;
            this.mode = mode;
            this.hasAudio = hasAudio;
            this.timestamp = timestamp;
        }
    }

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
        chatContainer = buildChatTab();
        actionsContainer = buildActionsTab();

        contentFrame.addView(feedContainer);
        contentFrame.addView(graphContainer);
        contentFrame.addView(controlsContainer);
        contentFrame.addView(chatContainer);
        contentFrame.addView(actionsContainer);
        root.addView(contentFrame);

        setContentView(root);
        requestNotificationPermissionIfNeeded();
        startTtsKeepAliveService();
        initAndroidTtsBridge();
        selectTab(0);
        startLiveStream();
        fetchActiveDialogue();
        gptInitialBalanceUsd = Double.longBitsToDouble(
                getSharedPreferences(PREFS, MODE_PRIVATE)
                        .getLong("gpt_balance_bits", Double.doubleToRawLongBits(20.83)));
        mainHandler.post(costPollRunnable);
    }

    private void requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= 33) {
            if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                    != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, 2803);
            }
        }
    }

    private void startTtsKeepAliveService() {
        try {
            Intent svc = new Intent(this, TtsKeepAliveService.class);
            if (Build.VERSION.SDK_INT >= 26) {
                startForegroundService(svc);
            } else {
                startService(svc);
            }
        } catch (Exception e) {
            Log.w(TAG, "Failed to start TtsKeepAliveService: " + e.getMessage());
        }
    }

    private void stopTtsKeepAliveService() {
        try {
            stopService(new Intent(this, TtsKeepAliveService.class));
        } catch (Exception ignored) {
        }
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
        countBadge.setPadding(dp(6), dp(4), dp(6), dp(4));
        header.addView(countBadge);

        costBadge = new TextView(this);
        costBadge.setText("$20.83");
        costBadge.setTextColor(Color.parseColor("#34D399"));
        costBadge.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f);
        costBadge.setTypeface(Typeface.DEFAULT_BOLD);
        costBadge.setPadding(dp(8), dp(4), dp(8), dp(4));
        GradientDrawable costBg = new GradientDrawable();
        costBg.setColor(Color.parseColor("#0F2922"));
        costBg.setCornerRadius(dp(6));
        costBg.setStroke(dp(1), Color.parseColor("#10B981"));
        costBadge.setBackground(costBg);
        costBadge.setOnClickListener(v -> showBalanceDialog());
        header.addView(costBadge);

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

        tabFeedBtn = makeTabButton("Feed");
        tabGraphBtn = makeTabButton("Graph");
        tabControlsBtn = makeTabButton("World");
        tabChatBtn = makeTabButton("Chat");
        tabActionsBtn = makeTabButton("Actions");

        tabFeedBtn.setOnClickListener(v -> selectTab(0));
        tabGraphBtn.setOnClickListener(v -> selectTab(1));
        tabControlsBtn.setOnClickListener(v -> selectTab(2));
        tabChatBtn.setOnClickListener(v -> selectTab(3));
        tabActionsBtn.setOnClickListener(v -> selectTab(4));

        bar.addView(tabFeedBtn);
        bar.addView(tabGraphBtn);
        bar.addView(tabControlsBtn);
        bar.addView(tabChatBtn);
        bar.addView(tabActionsBtn);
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
        label.setText("Skyrim Map & Live Knowledge Graph");
        label.setTextColor(TEXT_MUTED);
        label.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        toolbar.addView(label, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

        Button mapThemeBtn = makeSmallButton("Map");
        mapThemeBtn.setOnClickListener(v ->
                graphWebView.evaluateJavascript("window.toggleSkyrimMapTheme && window.toggleSkyrimMapTheme()", null));
        toolbar.addView(mapThemeBtn);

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

        Button conseqBtn = makeActionButton("Run Orchestrator Cycle", Color.parseColor("#A371F7"));
        conseqBtn.setOnClickListener(v -> postSidecar("/api/director/cycle", "{}"));
        btnRow.addView(conseqBtn, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

        container.addView(btnRow);

        // M24-3 (#459): Configurable Cadence Presets (Extreme vs Normal 5-min courier cooldown).
        LinearLayout presetRow = new LinearLayout(this);
        presetRow.setOrientation(LinearLayout.HORIZONTAL);
        LinearLayout.LayoutParams prp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        prp.setMargins(0, dp(8), 0, 0);
        presetRow.setLayoutParams(prp);

        Button extremeBtn = makeActionButton("Extreme (5s / 40s)", ACCENT_AMBER);
        extremeBtn.setOnClickListener(v -> postSidecar("/api/sim/cadence", "{\"preset\":\"extreme\"}"));
        presetRow.addView(extremeBtn, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

        View pSpacer = new View(this);
        presetRow.addView(pSpacer, new LinearLayout.LayoutParams(dp(8), 1));

        Button normalBtn = makeActionButton("Normal (15s / 5m)", ACCENT_GREEN);
        normalBtn.setOnClickListener(v -> postSidecar("/api/sim/cadence", "{\"preset\":\"normal\"}"));
        presetRow.addView(normalBtn, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

        container.addView(presetRow);

        // M26-5 (#530, #503, #506): Quick Per-Arc Cooldown & Courier Batch Size controls.
        LinearLayout m26Row = new LinearLayout(this);
        m26Row.setOrientation(LinearLayout.HORIZONTAL);
        LinearLayout.LayoutParams m26Lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        m26Lp.setMargins(0, dp(6), 0, 0);
        m26Row.setLayoutParams(m26Lp);

        Button arcFastBtn = makeActionButton("ArcCD 3m • Batch 3", ACCENT_BLUE);
        arcFastBtn.setOnClickListener(v -> postSidecar(
                "/api/sim/cadence",
                "{\"per_arc_cooldown_secs\":180,\"courier_batch_size\":3}"));
        m26Row.addView(arcFastBtn, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

        View m26Spacer = new View(this);
        m26Row.addView(m26Spacer, new LinearLayout.LayoutParams(dp(8), 1));

        Button arcSlowBtn = makeActionButton("ArcCD 15m • Batch 2", Color.parseColor("#A371F7"));
        arcSlowBtn.setOnClickListener(v -> postSidecar(
                "/api/sim/cadence",
                "{\"per_arc_cooldown_secs\":900,\"courier_batch_size\":2}"));
        m26Row.addView(arcSlowBtn, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f));

        container.addView(m26Row);

        cadenceStatusText = new TextView(this);
        cadenceStatusText.setText("Cadence: loading...");
        cadenceStatusText.setTextColor(Color.parseColor("#8B949E"));
        cadenceStatusText.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        cadenceStatusText.setPadding(dp(4), dp(6), dp(4), dp(2));
        container.addView(cadenceStatusText);

        Button refreshBtn = makeSmallButton("Refresh Consequences & Cadence");
        LinearLayout.LayoutParams rlp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        rlp.setMargins(0, dp(8), 0, dp(10));
        refreshBtn.setLayoutParams(rlp);
        refreshBtn.setOnClickListener(v -> {
            fetchCadenceStatus();
            fetchConsequences();
        });
        container.addView(refreshBtn);

        consequencesText = new TextView(this);
        consequencesText.setText("Tap 'Run Orchestrator Cycle' or 'Refresh' to inspect cascading world consequences.");
        consequencesText.setTextColor(TEXT_PRIMARY);
        consequencesText.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        consequencesText.setPadding(dp(10), dp(10), dp(10), dp(10));
        consequencesText.setBackground(makeRoundedBg(BG_CARD, BORDER_SUBTLE, dp(8)));
        container.addView(consequencesText, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1.0f));

        return container;
    }

    private LinearLayout buildChatTab() {
        LinearLayout container = new LinearLayout(this);
        container.setOrientation(LinearLayout.VERTICAL);
        container.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.VERTICAL);
        header.setBackgroundColor(BG_HEADER);
        header.setPadding(dp(12), dp(8), dp(12), dp(8));

        chatNpcHeader = new TextView(this);
        chatNpcHeader.setText("No active NPC dialogue");
        chatNpcHeader.setTextColor(TEXT_PRIMARY);
        chatNpcHeader.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15);
        chatNpcHeader.setTypeface(Typeface.DEFAULT_BOLD);
        header.addView(chatNpcHeader);

        chatSubHeader = new TextView(this);
        chatSubHeader.setText("Press E on an NPC in Skyrim to open live voice/text chat • TTS: initializing...");
        chatSubHeader.setTextColor(TEXT_MUTED);
        chatSubHeader.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11);
        header.addView(chatSubHeader);
        container.addView(header);

        chatListView = new ListView(this);
        chatListView.setDivider(null);
        chatListView.setDividerHeight(dp(6));
        chatListView.setPadding(dp(10), dp(8), dp(10), dp(8));
        chatListView.setClipToPadding(false);
        chatListView.setTranscriptMode(ListView.TRANSCRIPT_MODE_ALWAYS_SCROLL);
        chatAdapter = new ChatAdapter();
        chatListView.setAdapter(chatAdapter);
        container.addView(chatListView, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1.0f));

        LinearLayout inputBar = new LinearLayout(this);
        inputBar.setOrientation(LinearLayout.HORIZONTAL);
        inputBar.setBackgroundColor(BG_CARD);
        inputBar.setGravity(Gravity.CENTER_VERTICAL);
        inputBar.setPadding(dp(8), dp(6), dp(8), dp(6));

        chatInput = new EditText(this);
        chatInput.setHint("Speak or type to NPC...");
        chatInput.setHintTextColor(TEXT_MUTED);
        chatInput.setTextColor(TEXT_PRIMARY);
        chatInput.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        chatInput.setBackground(makeRoundedBg(BG_DARK, BORDER_SUBTLE, dp(18)));
        chatInput.setPadding(dp(12), dp(8), dp(12), dp(8));
        chatInput.setSingleLine(true);
        LinearLayout.LayoutParams inLp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f);
        inLp.setMargins(0, 0, dp(6), 0);
        inputBar.addView(chatInput, inLp);

        chatMicBtn = makeActionButton("Mic", ACCENT_GREEN);
        LinearLayout.LayoutParams micLp = new LinearLayout.LayoutParams(dp(56), dp(38));
        micLp.setMargins(0, 0, dp(6), 0);
        chatMicBtn.setLayoutParams(micLp);
        chatMicBtn.setOnClickListener(v -> toggleSpeechRecognition());
        inputBar.addView(chatMicBtn);

        chatSendBtn = makeActionButton("Send", ACCENT_BLUE);
        LinearLayout.LayoutParams sendLp = new LinearLayout.LayoutParams(dp(62), dp(38));
        chatSendBtn.setLayoutParams(sendLp);
        chatSendBtn.setOnClickListener(v -> {
            String msg = chatInput.getText().toString().trim();
            if (!msg.isEmpty()) {
                chatInput.setText("");
                sendMobileUtterance(msg, "text");
            }
        });
        inputBar.addView(chatSendBtn);

        container.addView(inputBar);
        return container;
    }

    private final Runnable costPollRunnable = new Runnable() {
        @Override
        public void run() {
            fetchGptCostTelemetry();
            mainHandler.postDelayed(this, 4000);
        }
    };

    private void fetchGptCostTelemetry() {
        executor.execute(() -> {
            try {
                URL url = new URL(baseUrl + "/api/telemetry/cost");
                HttpURLConnection conn = (HttpURLConnection) url.openConnection();
                conn.setConnectTimeout(3000);
                conn.setReadTimeout(4000);
                if (conn.getResponseCode() == 200) {
                    StringBuilder sb = new StringBuilder();
                    try (BufferedReader br = new BufferedReader(
                            new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8))) {
                        String line;
                        while ((line = br.readLine()) != null) sb.append(line);
                    }
                    JSONObject obj = new JSONObject(sb.toString());
                    double spend = obj.optDouble("estimated_usd", 0.0);
                    int calls = obj.optInt("total_calls", 0);
                    long tokens = obj.optLong("total_tokens", 0L);
                    String model = obj.optString("active_model", "gpt");
                    mainHandler.post(() -> {
                        lastEstimatedUsd = spend;
                        lastTotalCalls = calls;
                        lastTotalTokens = tokens;
                        lastActiveModel = model;
                        updateCostBadgeUi();
                    });
                }
                conn.disconnect();
            } catch (Exception ignored) {
            }
        });
    }

    private void updateCostBadgeUi() {
        if (costBadge == null) return;
        double remaining = Math.max(0.0, gptInitialBalanceUsd - lastEstimatedUsd);
        costBadge.setText(String.format(java.util.Locale.US, "$%.2f", remaining));
        int color = remaining < 0.25 ? Color.parseColor("#F87171")
                : (remaining < 1.00 ? Color.parseColor("#FBBF24") : Color.parseColor("#34D399"));
        costBadge.setTextColor(color);
    }

    private void showBalanceDialog() {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(20), dp(14), dp(20), dp(8));

        double remaining = Math.max(0.0, gptInitialBalanceUsd - lastEstimatedUsd);
        TextView info = new TextView(this);
        info.setText(String.format(java.util.Locale.US,
                "Model: %s\nAPI Calls: %d | Tokens: %d\nSession Spend: $%.4f\nRemaining: $%.4f\n\nEnter your current OpenAI USD balance:",
                lastActiveModel, lastTotalCalls, lastTotalTokens, lastEstimatedUsd, remaining));
        info.setTextSize(13f);
        box.addView(info);

        EditText input = new EditText(this);
        input.setInputType(android.text.InputType.TYPE_CLASS_NUMBER | android.text.InputType.TYPE_NUMBER_FLAG_DECIMAL);
        input.setText(String.format(java.util.Locale.US, "%.2f", gptInitialBalanceUsd));
        box.addView(input);

        new AlertDialog.Builder(this)
                .setTitle("GPT API Balance & Spend")
                .setView(box)
                .setPositiveButton("Save", (d, w) -> {
                    try {
                        double val = Double.parseDouble(input.getText().toString().trim());
                        if (val >= 0.0) {
                            gptInitialBalanceUsd = val;
                            getSharedPreferences(PREFS, MODE_PRIVATE)
                                    .edit()
                                    .putLong("gpt_balance_bits", Double.doubleToRawLongBits(val))
                                    .apply();
                            updateCostBadgeUi();
                        }
                    } catch (Exception ignored) {
                    }
                })
                .setNegativeButton("Close", null)
                .show();
    }

    private LinearLayout buildActionsTab() {
        LinearLayout container = new LinearLayout(this);
        container.setOrientation(LinearLayout.VERTICAL);
        container.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        actionsWebView = new WebView(this);
        actionsWebView.setLayoutParams(new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1.0f));
        actionsWebView.setBackgroundColor(Color.parseColor("#0B1120"));
        WebSettings ws = actionsWebView.getSettings();
        ws.setJavaScriptEnabled(true);
        ws.setDomStorageEnabled(true);
        ws.setBuiltInZoomControls(true);
        ws.setDisplayZoomControls(false);
        actionsWebView.setWebViewClient(new WebViewClient());
        container.addView(actionsWebView);
        return container;
    }

    private void selectTab(int index) {
        currentTabIndex = index;
        feedContainer.setVisibility(index == 0 ? View.VISIBLE : View.GONE);
        graphContainer.setVisibility(index == 1 ? View.VISIBLE : View.GONE);
        controlsContainer.setVisibility(index == 2 ? View.VISIBLE : View.GONE);
        chatContainer.setVisibility(index == 3 ? View.VISIBLE : View.GONE);
        actionsContainer.setVisibility(index == 4 ? View.VISIBLE : View.GONE);

        styleTabButton(tabFeedBtn, index == 0);
        styleTabButton(tabGraphBtn, index == 1);
        styleTabButton(tabControlsBtn, index == 2);
        styleTabButton(tabChatBtn, index == 3);
        styleTabButton(tabActionsBtn, index == 4);

        if (index == 1 && TextUtils.isEmpty(graphWebView.getUrl())) {
            graphWebView.loadUrl(baseUrl + "/");
        }
        if (index == 2) {
            fetchCadenceStatus();
            fetchConsequences();
        }
        if (index == 3) {
            fetchActiveDialogue();
        }
        if (index == 4 && actionsWebView != null) {
            String targetUrl = baseUrl + "/actions-graph";
            if (!targetUrl.equals(actionsWebView.getUrl())) {
                actionsWebView.loadUrl(targetUrl);
            }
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
                        if (ttsReady) {
                            registerTtsWorker(true);
                        }
                        try (BufferedReader br = new BufferedReader(
                                new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8))) {
                            String line;
                            String currentEventType = "";
                            while (sseRunning.get() && (line = br.readLine()) != null) {
                                if (line.isEmpty()) {
                                    currentEventType = "";
                                    continue;
                                }
                                if (line.startsWith("event:")) {
                                    currentEventType = line.substring(6).trim();
                                    continue;
                                }
                                if (line.startsWith("data:")) {
                                    String data = line.substring(5).trim();
                                    if (!data.isEmpty() && data.startsWith("{")) {
                                        try {
                                            JSONObject json = new JSONObject(data);
                                            if ("tts_synthesize_request".equals(currentEventType)) {
                                                handleTtsSynthesizeJob(json);
                                            } else {
                                                handleDialogueSseEntry(json);
                                                EventItem item = parseJournalEntry(json);
                                                if (item != null) {
                                                    mainHandler.post(() -> {
                                                        addEventUi(item);
                                                        applyFilter();
                                                    });
                                                }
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
        // M24-3 (#458): Secondary dedup against identical summary within the last 10 events.
        int checkLimit = Math.min(allEvents.size(), 10);
        for (int i = 0; i < checkLimit; i++) {
            EventItem existing = allEvents.get(i);
            if (existing.summary.equals(item.summary) && existing.timestamp.equals(item.timestamp)) {
                return;
            }
        }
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
                conn.setConnectTimeout(5000);
                conn.setReadTimeout(45000);
                try (OutputStream os = conn.getOutputStream()) {
                    os.write(jsonBody.getBytes(StandardCharsets.UTF_8));
                }
                int code = conn.getResponseCode();
                conn.disconnect();
                mainHandler.post(() -> {
                    Toast.makeText(this, path + " -> HTTP " + code, Toast.LENGTH_SHORT).show();
                    fetchCadenceStatus();
                    fetchConsequences();
                });
            } catch (Exception e) {
                mainHandler.post(() -> Toast.makeText(this, "Error: " + e.getMessage(), Toast.LENGTH_SHORT).show());
            }
        });
    }

    private void fetchCadenceStatus() {
        executor.execute(() -> {
            try {
                URL url = new URL(baseUrl + "/api/sim/cadence");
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
                    JSONObject obj = new JSONObject(sb.toString());
                    String preset = obj.optString("preset", "extreme").toUpperCase(Locale.US);
                    long tick = obj.optLong("world_tick_interval_secs", 5);
                    long courierCd = obj.optLong("courier_cooldown_secs", 40);
                    long perArcCd = obj.optLong("per_arc_cooldown_secs", 180);
                    int batchSize = obj.optInt("courier_batch_size", 3);
                    int queued = obj.optInt("pending_courier_count", 0);
                    long nextIn = obj.optLong("courier_seconds_until_next", 0);
                    final String statusLine = "Cadence: " + preset
                            + " • Tick " + tick + "s"
                            + " • ArcCD " + perArcCd + "s"
                            + " • CourierCD " + courierCd + "s (Batch " + batchSize + ")"
                            + " • Queued: " + queued
                            + (nextIn > 0 ? " (next " + nextIn + "s)" : "");
                    mainHandler.post(() -> {
                        if (cadenceStatusText != null) cadenceStatusText.setText(statusLine);
                    });
                }
                conn.disconnect();
            } catch (Exception ignored) {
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
                            int depth = p.optInt("cascade_depth", 0);
                            String parentId = p.optString("parent_consequence_id", "");
                            String status = p.optString("resolution_status", "active");
                            String chainTag = depth > 0 ? (" [CASCADE d=" + depth + " <- " + parentId + "]") : "";
                            out.append("• ").append(modeBadge).append(chainTag)
                               .append(" (").append(status).append(") [")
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

    // --- M28-4: Mobile Telegram-Style Chat + Native Android Google STT + Google Neural TTS Bridge ---

    private void handleDialogueSseEntry(JSONObject entry) {
        String kind = entry.optString("kind", "");
        JSONObject payload = entry.optJSONObject("payload");
        if (payload == null) return;
        if ("dialogue_opened".equals(kind) || "dialogue_prewarm".equals(kind)) {
            mainHandler.post(() -> {
                activeChatNpcId = payload.optString("npc_id", activeChatNpcId);
                activeChatNpcName = payload.optString("npc_name", activeChatNpcId);
                activeChatLocation = payload.optString("location_id", activeChatLocation);
                activeChatOpen = true;
                updateChatHeaderUi();
                fetchActiveDialogue();
                selectTab(3);
            });
        } else if ("dialogue_message".equals(kind)) {
            JSONObject session = payload.optJSONObject("session");
            if (session != null) {
                mainHandler.post(() -> applyActiveDialogueJson(session, true));
            }
        } else if ("dialogue_closed".equals(kind)) {
            mainHandler.post(() -> {
                activeChatOpen = false;
                fetchActiveDialogue();
            });
        } else if ("dialogue_public_message".equals(kind)) {
            JSONObject pub = payload.optJSONObject("public_channel");
            if (pub != null && !activeChatOpen) {
                mainHandler.post(() -> applyPublicChannelJson(pub));
            }
        }
    }

    private void fetchActiveDialogue() {
        executor.execute(() -> {
            try {
                URL url = new URL(baseUrl + "/api/dialogue/active");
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
                    boolean isActive = root.optBoolean("active", false);
                    JSONObject session = root.optJSONObject("session");
                    JSONObject pub = root.optJSONObject("public_channel");
                    if (isActive && session != null) {
                        mainHandler.post(() -> applyActiveDialogueJson(session, true));
                    } else if (pub != null) {
                        mainHandler.post(() -> applyPublicChannelJson(pub));
                    } else if (session != null) {
                        mainHandler.post(() -> applyActiveDialogueJson(session, false));
                    }
                }
                conn.disconnect();
            } catch (Exception ignored) {
            }
        });
    }

    private void applyActiveDialogueJson(JSONObject session, boolean isActive) {
        activeChatNpcId = session.optString("npc_id", activeChatNpcId);
        activeChatNpcName = session.optString("npc_name", activeChatNpcId);
        activeChatLocation = session.optString("location_id", "");
        activeChatOpen = isActive;
        chatMessages.clear();
        JSONArray arr = session.optJSONArray("messages");
        if (arr != null) {
            for (int i = 0; i < arr.length(); i++) {
                JSONObject m = arr.optJSONObject(i);
                if (m == null) continue;
                String ts = m.optString("timestamp_utc", "");
                if (ts.length() >= 19) ts = ts.substring(11, 19);
                chatMessages.add(new ChatItem(
                        m.optString("id", String.valueOf(i)),
                        m.optString("sender", "npc"),
                        m.optString("sender_name", ""),
                        m.optString("text", ""),
                        m.optString("mode", "text"),
                        !TextUtils.isEmpty(m.optString("audio_path", "")),
                        ts
                ));
            }
        }
        updateChatHeaderUi();
        chatAdapter.notifyDataSetChanged();
        if (!chatMessages.isEmpty()) {
            chatListView.setSelection(chatMessages.size() - 1);
        }
    }

    private void applyPublicChannelJson(JSONObject pub) {
        activeChatOpen = false;
        publicLocation = pub.optString("location_id", "skyrim");
        publicNearbyCount = pub.optInt("nearby_count", 0);
        chatMessages.clear();
        JSONArray arr = pub.optJSONArray("messages");
        if (arr != null) {
            for (int i = 0; i < arr.length(); i++) {
                JSONObject m = arr.optJSONObject(i);
                if (m == null) continue;
                String ts = m.optString("timestamp_utc", "");
                if (ts.length() >= 19) ts = ts.substring(11, 19);
                chatMessages.add(new ChatItem(
                        m.optString("id", String.valueOf(i)),
                        m.optString("sender", "npc"),
                        m.optString("sender_name", ""),
                        m.optString("text", ""),
                        m.optString("mode", "public"),
                        !TextUtils.isEmpty(m.optString("audio_path", "")),
                        ts
                ));
            }
        }
        updateChatHeaderUi();
        chatAdapter.notifyDataSetChanged();
        if (!chatMessages.isEmpty()) {
            chatListView.setSelection(chatMessages.size() - 1);
        }
    }

    private void updateChatHeaderUi() {
        if (chatNpcHeader == null || chatSubHeader == null) return;
        String ttsPart = ttsReady ? "Android Google TTS: ONLINE" : "Android Google TTS: offline";
        if (activeChatOpen) {
            chatNpcHeader.setText("● " + activeChatNpcName);
            chatNpcHeader.setTextColor(ACCENT_GREEN);
            String locPart = activeChatLocation.isEmpty() ? "" : ("Location: " + activeChatLocation + " • ");
            chatSubHeader.setText(locPart + "1-ON-1 DIALOGUE • " + ttsPart);
        } else {
            chatNpcHeader.setText("📢 Public — " + publicLocation + " (" + publicNearbyCount + " nearby)");
            chatNpcHeader.setTextColor(Color.parseColor("#F0B84D"));
            chatSubHeader.setText("CROWD CHANNEL (speak/shout to nearby NPCs) • " + ttsPart);
        }
    }

    private void sendMobileUtterance(String text, String mode) {
        final boolean isPublic = !activeChatOpen || activeChatNpcId == null || activeChatNpcId.isEmpty();
        // Optimistically show player bubble while waiting for LLM + TTS.
        chatMessages.add(new ChatItem(
                "local_" + System.nanoTime(),
                "player",
                isPublic ? "You (Public)" : "You",
                text,
                isPublic ? ("public_" + mode) : mode,
                false,
                "..."
        ));
        chatAdapter.notifyDataSetChanged();
        chatListView.setSelection(chatMessages.size() - 1);

        executor.execute(() -> {
            try {
                JSONObject body = new JSONObject();
                String endpoint;
                if (isPublic) {
                    body.put("text", text);
                    body.put("mode", mode);
                    endpoint = baseUrl + "/api/dialogue/public";
                } else {
                    body.put("npc_id", activeChatNpcId);
                    body.put("text", text);
                    body.put("mode", mode);
                    endpoint = baseUrl + "/api/dialogue/utterance";
                }

                URL url = new URL(endpoint);
                HttpURLConnection conn = (HttpURLConnection) url.openConnection();
                conn.setRequestMethod("POST");
                conn.setRequestProperty("Content-Type", "application/json");
                conn.setDoOutput(true);
                conn.setConnectTimeout(5000);
                // M34-2 (journal#645): No read timeout so slow local Ollama generations never fail with Send timeout.
                conn.setReadTimeout(0);
                try (OutputStream os = conn.getOutputStream()) {
                    os.write(body.toString().getBytes(StandardCharsets.UTF_8));
                }
                int code = conn.getResponseCode();
                if (code == 200) {
                    StringBuilder sb = new StringBuilder();
                    try (BufferedReader br = new BufferedReader(
                            new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8))) {
                        String line;
                        while ((line = br.readLine()) != null) sb.append(line);
                    }
                    JSONObject resp = new JSONObject(sb.toString());
                    if (isPublic) {
                        JSONObject pub = resp.optJSONObject("public_channel");
                        if (pub != null) {
                            mainHandler.post(() -> applyPublicChannelJson(pub));
                        }
                    } else {
                        JSONObject session = resp.optJSONObject("session");
                        if (session != null) {
                            mainHandler.post(() -> applyActiveDialogueJson(session, true));
                        }
                    }
                } else {
                    mainHandler.post(() -> Toast.makeText(this, "Utterance HTTP " + code, Toast.LENGTH_SHORT).show());
                }
                conn.disconnect();
            } catch (Exception e) {
                mainHandler.post(() -> Toast.makeText(this, "Send error: " + e.getMessage(), Toast.LENGTH_SHORT).show());
            }
        });
    }

    private void toggleSpeechRecognition() {
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO}, REQ_RECORD_AUDIO);
            return;
        }
        if (!SpeechRecognizer.isRecognitionAvailable(this)) {
            Toast.makeText(this, "Android SpeechRecognizer unavailable on this device", Toast.LENGTH_SHORT).show();
            return;
        }
        if (manualMicActive) {
            // M34-2 (journal#646): Manual Stop — finalize accumulated voice transcript and send.
            manualMicActive = false;
            sttListening = false;
            chatMicBtn.setText("Mic");
            chatMicBtn.setBackground(makeRoundedBg(ACCENT_GREEN, Color.TRANSPARENT, dp(8)));
            if (speechRecognizer != null) {
                try {
                    speechRecognizer.stopListening();
                    speechRecognizer.cancel();
                } catch (Exception ignored) {
                }
            }
            String pending = latestPartialSpeech.trim();
            if (!pending.isEmpty()) {
                if (voiceDraftBuffer.length() > 0) voiceDraftBuffer.append(' ');
                voiceDraftBuffer.append(pending);
                latestPartialSpeech = "";
            }
            String fullSpoken = voiceDraftBuffer.toString().trim();
            voiceDraftBuffer.setLength(0);
            chatInput.setText("");
            if (!fullSpoken.isEmpty()) {
                sendMobileUtterance(fullSpoken, "speech");
            }
            return;
        }
        if (speechRecognizer == null) {
            speechRecognizer = SpeechRecognizer.createSpeechRecognizer(this);
            speechRecognizer.setRecognitionListener(new RecognitionListener() {
                @Override public void onReadyForSpeech(Bundle params) {
                    if (manualMicActive) {
                        chatMicBtn.setText("Stop");
                        chatMicBtn.setBackground(makeRoundedBg(Color.parseColor("#DA3633"), Color.TRANSPARENT, dp(8)));
                    }
                }
                @Override public void onBeginningOfSpeech() {}
                @Override public void onRmsChanged(float rmsdB) {}
                @Override public void onBufferReceived(byte[] buffer) {}
                @Override public void onEndOfSpeech() {
                    sttListening = false;
                }
                @Override public void onError(int error) {
                    sttListening = false;
                    String reason = describeSpeechError(error);
                    Log.w(TAG, "SpeechRecognizer onError: " + error + " (" + reason + "), manualMicActive=" + manualMicActive);
                    if (manualMicActive && (error == SpeechRecognizer.ERROR_NO_MATCH
                            || error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT
                            || error == SpeechRecognizer.ERROR_RECOGNIZER_BUSY)) {
                        // Seamless auto-restart on silence/pause/cutoff while user is still recording (journal#646).
                        mainHandler.postDelayed(() -> {
                            if (manualMicActive) startSpeechListeningSegment();
                        }, 150);
                        return;
                    }
                    manualMicActive = false;
                    chatMicBtn.setText("Mic");
                    chatMicBtn.setBackground(makeRoundedBg(ACCENT_GREEN, Color.TRANSPARENT, dp(8)));
                    Toast.makeText(MainActivity.this, "Speech: " + reason + " (" + error + ")", Toast.LENGTH_SHORT).show();
                }
                @Override public void onResults(Bundle results) {
                    sttListening = false;
                    ArrayList<String> matches = results.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                    if (matches != null && !matches.isEmpty()) {
                        String seg = matches.get(0).trim();
                        if (!seg.isEmpty()) {
                            if (voiceDraftBuffer.length() > 0) voiceDraftBuffer.append(' ');
                            voiceDraftBuffer.append(seg);
                        }
                    }
                    latestPartialSpeech = "";
                    chatInput.setText(voiceDraftBuffer.toString());
                    if (manualMicActive) {
                        // Keep dictating seamlessly across 15s Android SpeechRecognizer segments until user taps Stop!
                        mainHandler.postDelayed(() -> {
                            if (manualMicActive) startSpeechListeningSegment();
                        }, 100);
                    } else {
                        chatMicBtn.setText("Mic");
                        chatMicBtn.setBackground(makeRoundedBg(ACCENT_GREEN, Color.TRANSPARENT, dp(8)));
                        String fullSpoken = voiceDraftBuffer.toString().trim();
                        voiceDraftBuffer.setLength(0);
                        chatInput.setText("");
                        if (!fullSpoken.isEmpty()) {
                            sendMobileUtterance(fullSpoken, "speech");
                        }
                    }
                }
                @Override public void onPartialResults(Bundle partialResults) {
                    ArrayList<String> partial = partialResults.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                    if (partial != null && !partial.isEmpty()) {
                        latestPartialSpeech = partial.get(0).trim();
                        String preview = voiceDraftBuffer.length() > 0
                                ? (voiceDraftBuffer.toString() + " " + latestPartialSpeech)
                                : latestPartialSpeech;
                        chatInput.setText(preview);
                    }
                }
                @Override public void onEvent(int eventType, Bundle params) {}
            });
        }
        voiceDraftBuffer.setLength(0);
        latestPartialSpeech = "";
        manualMicActive = true;
        chatMicBtn.setText("Stop");
        chatMicBtn.setBackground(makeRoundedBg(Color.parseColor("#DA3633"), Color.TRANSPARENT, dp(8)));
        startSpeechListeningSegment();
    }

    private void startSpeechListeningSegment() {
        if (speechRecognizer == null || !manualMicActive) return;
        try {
            speechRecognizer.cancel();
        } catch (Exception ignored) {
        }
        Intent intent = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH);
        intent.putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM);
        intent.putExtra(RecognizerIntent.EXTRA_LANGUAGE, Locale.getDefault().toLanguageTag());
        intent.putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true);
        intent.putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, 15000L);
        intent.putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_POSSIBLY_COMPLETE_SILENCE_LENGTH_MILLIS, 15000L);
        intent.putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_MINIMUM_LENGTH_MILLIS, 60000L);
        sttListening = true;
        speechRecognizer.startListening(intent);
    }

    private String describeSpeechError(int error) {
        switch (error) {
            case SpeechRecognizer.ERROR_AUDIO: return "Audio recording error";
            case SpeechRecognizer.ERROR_CLIENT: return "Client error";
            case SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS: return "Mic permission required";
            case SpeechRecognizer.ERROR_NETWORK: return "Network error";
            case SpeechRecognizer.ERROR_NETWORK_TIMEOUT: return "Network timeout";
            case SpeechRecognizer.ERROR_NO_MATCH: return "No speech recognized";
            case SpeechRecognizer.ERROR_RECOGNIZER_BUSY: return "Recognizer busy";
            case SpeechRecognizer.ERROR_SERVER: return "Speech server error";
            case SpeechRecognizer.ERROR_SPEECH_TIMEOUT: return "Speech timeout";
            default: return "Error";
        }
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQ_RECORD_AUDIO && grantResults.length > 0
                && grantResults[0] == PackageManager.PERMISSION_GRANTED) {
            toggleSpeechRecognition();
        }
    }

    private void initAndroidTtsBridge() {
        ttsEngine = new TextToSpeech(this, status -> {
            if (status == TextToSpeech.SUCCESS) {
                ttsReady = true;
                ttsEngine.setOnUtteranceProgressListener(new UtteranceProgressListener() {
                    @Override public void onStart(String utteranceId) {}
                    @Override public void onDone(String utteranceId) {
                        File wavFile = pendingTtsFiles.remove(utteranceId);
                        if (wavFile != null && wavFile.exists()) {
                            uploadSynthesizedWav(utteranceId, wavFile);
                        }
                    }
                    @Override public void onError(String utteranceId) {
                        File wavFile = pendingTtsFiles.remove(utteranceId);
                        if (wavFile != null) wavFile.delete();
                    }
                });
                registerTtsWorker(true);
                mainHandler.post(this::updateChatHeaderUi);
            } else {
                Log.w(TAG, "Android TextToSpeech init failed: " + status);
            }
        });
    }

    private void registerTtsWorker(boolean online) {
        executor.execute(() -> {
            try {
                JSONObject body = new JSONObject();
                body.put("online", online);
                body.put("device_name", Build.MANUFACTURER + " " + Build.MODEL);
                URL url = new URL(baseUrl + "/api/tts/register_worker");
                HttpURLConnection conn = (HttpURLConnection) url.openConnection();
                conn.setRequestMethod("POST");
                conn.setRequestProperty("Content-Type", "application/json");
                conn.setDoOutput(true);
                conn.setConnectTimeout(3000);
                conn.setReadTimeout(3000);
                try (OutputStream os = conn.getOutputStream()) {
                    os.write(body.toString().getBytes(StandardCharsets.UTF_8));
                }
                conn.getResponseCode();
                conn.disconnect();
            } catch (Exception ignored) {
            }
        });
    }

    private void handleTtsSynthesizeJob(JSONObject job) {
        if (!ttsReady || ttsEngine == null) return;
        String requestId = job.optString("request_id", "");
        String text = job.optString("text", "").trim();
        String gender = job.optString("gender", "Male").toLowerCase(Locale.US);
        String lang = job.optString("language", "en-US");
        if (requestId.isEmpty() || text.isEmpty()) return;

        Locale targetLocale = lang.toLowerCase(Locale.US).startsWith("ru")
                ? new Locale("ru", "RU")
                : Locale.US;
        boolean wantFemale = gender.contains("female") || gender.equals("f");
        selectVoiceForLocaleAndGender(targetLocale, wantFemale);

        File outFile = new File(getCacheDir(), "tts_" + requestId + ".wav");
        pendingTtsFiles.put(requestId, outFile);
        Bundle params = new Bundle();
        int rc = ttsEngine.synthesizeToFile(text, params, outFile, requestId);
        if (rc != TextToSpeech.SUCCESS) {
            pendingTtsFiles.remove(requestId);
            outFile.delete();
        }
    }

    private void selectVoiceForLocaleAndGender(Locale targetLocale, boolean wantFemale) {
        try {
            ttsEngine.setLanguage(targetLocale);
            Set<Voice> voices = ttsEngine.getVoices();
            if (voices == null || voices.isEmpty()) return;
            String wantLang = targetLocale.getLanguage();
            Voice best = null;
            int bestScore = Integer.MIN_VALUE;
            for (Voice v : voices) {
                if (v.getLocale() == null || !wantLang.equalsIgnoreCase(v.getLocale().getLanguage())) {
                    continue;
                }
                int score = v.getQuality();
                if (!v.isNetworkConnectionRequired()) score += 50;
                String name = v.getName().toLowerCase(Locale.US);
                // Google TTS internal naming (verified live on Samsung S26 Ultra):
                // Russian: ru-ru-x-ruf is Male (deep); ru-ru-x-rud / ruc / rue / dfc are Female.
                // English: en-us-x-tpd / iom / iol are Male; en-us-x-sfg / tpf / iob are Female.
                boolean looksFemale = name.contains("female")
                        || name.contains("-f-")
                        || name.contains("dfc")
                        || name.contains("ru-ru-x-rud")
                        || name.contains("ru-ru-x-ruc")
                        || name.contains("ru-ru-x-rue")
                        || name.contains("en-us-x-sfg")
                        || name.contains("en-us-x-tpf")
                        || name.contains("en-us-x-iob");
                boolean looksMale = name.contains("male")
                        || name.contains("-m-")
                        || name.contains("dmc")
                        || name.contains("ru-ru-x-ruf")
                        || name.contains("en-us-x-tpd")
                        || name.contains("en-us-x-iom")
                        || name.contains("en-us-x-iol");
                if (wantFemale && looksFemale) score += 200;
                if (!wantFemale && looksMale) score += 200;
                if (score > bestScore) {
                    bestScore = score;
                    best = v;
                }
            }
            if (best != null) {
                Log.i(TAG, "Selected TTS voice: " + best.getName() + " (wantFemale=" + wantFemale + ", score=" + bestScore + ")");
                ttsEngine.setVoice(best);
            }
        } catch (Exception e) {
            Log.w(TAG, "Voice selection fallback: " + e.getMessage());
        }
    }

    private void uploadSynthesizedWav(String requestId, File wavFile) {
        executor.execute(() -> {
            try {
                byte[] data = new byte[(int) wavFile.length()];
                try (FileInputStream fis = new FileInputStream(wavFile)) {
                    int offset = 0;
                    while (offset < data.length) {
                        int read = fis.read(data, offset, data.length - offset);
                        if (read <= 0) break;
                        offset += read;
                    }
                }
                URL url = new URL(baseUrl + "/api/tts/upload/" + requestId);
                HttpURLConnection conn = (HttpURLConnection) url.openConnection();
                conn.setRequestMethod("POST");
                conn.setRequestProperty("Content-Type", "audio/wav");
                conn.setDoOutput(true);
                conn.setConnectTimeout(4000);
                conn.setReadTimeout(6000);
                try (OutputStream os = conn.getOutputStream()) {
                    os.write(data);
                }
                int code = conn.getResponseCode();
                Log.i(TAG, "Uploaded Android TTS WAV for " + requestId + " (" + data.length + "B) -> HTTP " + code);
                conn.disconnect();
            } catch (Exception e) {
                Log.w(TAG, "Failed uploading TTS WAV: " + e.getMessage());
            } finally {
                wavFile.delete();
            }
        });
    }

    private class ChatAdapter extends BaseAdapter {
        @Override public int getCount() { return chatMessages.size(); }
        @Override public Object getItem(int position) { return chatMessages.get(position); }
        @Override public long getItemId(int position) { return position; }

        @Override
        public View getView(int position, View convertView, ViewGroup parent) {
            ChatItem item = chatMessages.get(position);
            boolean isPlayer = "player".equals(item.sender);

            LinearLayout row = new LinearLayout(MainActivity.this);
            row.setOrientation(LinearLayout.HORIZONTAL);
            row.setGravity(isPlayer ? Gravity.END : Gravity.START);
            row.setPadding(dp(4), dp(2), dp(4), dp(2));

            LinearLayout bubble = new LinearLayout(MainActivity.this);
            bubble.setOrientation(LinearLayout.VERTICAL);
            int bg = isPlayer ? Color.parseColor("#1F6FEB") : Color.parseColor("#1C232D");
            int border = isPlayer ? Color.TRANSPARENT : BORDER_SUBTLE;
            bubble.setBackground(makeRoundedBg(bg, border, dp(12)));
            bubble.setPadding(dp(10), dp(7), dp(10), dp(7));
            LinearLayout.LayoutParams bLp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            bLp.setMargins(isPlayer ? dp(48) : 0, 0, isPlayer ? 0 : dp(48), 0);
            bubble.setLayoutParams(bLp);

            if (!isPlayer) {
                TextView name = new TextView(MainActivity.this);
                name.setText(item.senderName + (item.hasAudio ? " [3D Audio]" : ""));
                name.setTextColor(ACCENT_AMBER);
                name.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11);
                name.setTypeface(Typeface.DEFAULT_BOLD);
                bubble.addView(name);
            }

            TextView body = new TextView(MainActivity.this);
            body.setText(item.text);
            body.setTextColor(Color.WHITE);
            body.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
            bubble.addView(body);

            TextView meta = new TextView(MainActivity.this);
            meta.setText((isPlayer ? ("speech".equals(item.mode) ? "Voice • " : "Text • ") : "") + item.timestamp);
            meta.setTextColor(isPlayer ? Color.parseColor("#D0E4FF") : TEXT_MUTED);
            meta.setTextSize(TypedValue.COMPLEX_UNIT_SP, 10);
            meta.setGravity(Gravity.END);
            bubble.addView(meta);

            row.addView(bubble);
            return row;
        }
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        registerTtsWorker(false);
        stopTtsKeepAliveService();
        stopLiveStream();
        if (speechRecognizer != null) {
            speechRecognizer.destroy();
            speechRecognizer = null;
        }
        if (ttsEngine != null) {
            ttsEngine.stop();
            ttsEngine.shutdown();
            ttsEngine = null;
        }
        executor.shutdownNow();
    }
}

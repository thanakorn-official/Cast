package dev.castnoah.app;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.res.ColorStateList;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.Typeface;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.InsetDrawable;
import android.graphics.drawable.LayerDrawable;
import android.graphics.drawable.RippleDrawable;
import android.graphics.drawable.StateListDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.os.SystemClock;
import android.provider.Settings;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.style.ForegroundColorSpan;
import android.text.style.RelativeSizeSpan;
import android.text.style.StyleSpan;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.FileDescriptor;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;

/**
 * What the user opens: whether the PC is there, what is missing if not, and the button that begins.
 *
 * Cast on the PC keeps asking this screen through `adb shell dumpsys activity`, which needs no port and which
 * Android lets nobody but `adb` and the system do. The PC says who it is, and this says what the user wants. The
 * picture itself is shown by the activity that the PC then opens.
 */
public final class Home extends Activity {
    /** The first word of each answer, and how both sides are to be read. */
    private static final String ANSWER = "cast-home 1 ";
    private static final String VERSION = "1";
    /** The PC asks at least every two seconds, but `adb` can be busy. */
    private static final long GONE = 9000;
    /** For how long a wish that nobody has heard counts. */
    private static final long UNHEARD = 9000;
    /** How long the PC may take until its picture covers this. */
    private static final long SLOW = 60000;
    private static final long LOOK_EVERY = 1000;
    /** How high the ledge below the statue is: 7 of its top, and its front. */
    private static final int LEDGE = 16;
    private static final String[] MODES = {"mirror", "extend", "main"};
    private static final int[] NAMES = {R.string.mirror, R.string.extend, R.string.main};
    private static final int[] MEANINGS = {R.string.mirror_means, R.string.extend_means, R.string.main_means};

    private final Handler clock = new Handler(Looper.getMainLooper());
    private final Runnable look = new Runnable() {
        @Override
        public void run() {
            show();
            clock.postDelayed(this, LOOK_EVERY);
        }
    };

    /** What the PC said last, and when. */
    private boolean heard;
    private long heardAt;
    private String pc = "";
    /** Whether it can add a display: "yes", "driver" if that is missing, or "busy". */
    private String adds = "yes";
    private String note = "";

    /** What the user has chosen here, or else what was used on the PC. */
    private String mode = MODES[0];
    private boolean chosen;
    /** The wish to begin, or 0. Each has a number of its own, so that the PC takes it only once. */
    private long wish;
    private long wishedAt;
    private boolean taken;
    private boolean unanswered;
    private boolean visible;
    private boolean inSettings;

    /** The ground on which the moai stands. It has the colour of Cast while the PC is there. */
    private FrameLayout stage;
    private ImageView moai;
    private TextView title;
    private TextView lead;
    private TextView trouble;
    private LinearLayout steps;
    private final Step[] step = new Step[3];
    private Button settings;
    private LinearLayout ready;
    private RadioGroup choices;
    private final RadioButton[] choice = new RadioButton[MODES.length];
    private TextView limit;
    /** Below what scrolls, so that the button is always there, with a line above. */
    private LinearLayout foot;
    private Button start;
    /** What is on the screen now, so that a screen reader is not told the same again and again. */
    private String shown = "";

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state != null) {
            chosen = state.getBoolean("chosen");
            mode = state.getString("mode", mode);
        }
        build();
    }

    @Override
    public void onConfigurationChanged(Configuration now) {
        super.onConfigurationChanged(now);
        // A phone on its side has room beside the moai, not below it.
        build();
        shown = "";
        show();
    }

    @Override
    protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putBoolean("chosen", chosen);
        state.putString("mode", mode);
    }

    @Override
    protected void onStart() {
        super.onStart();
        visible = true;
        inSettings = false;
        look.run();
    }

    @Override
    protected void onStop() {
        super.onStop();
        visible = false;
        clock.removeCallbacks(look);
        // Asking a screen that nobody sees would wake this app again and again. So it stays only while the user
        // is in the settings that it has opened, or the device is locked.
        if (!inSettings && !isChangingConfigurations() && getSystemService(PowerManager.class).isInteractive()) finish();
    }

    // ---- The PC ----

    @Override
    public void dump(String prefix, FileDescriptor out, PrintWriter writer, String[] args) {
        if (args == null || args.length != 2 || !args[0].equals("cast")) {
            super.dump(prefix, out, writer, args);
            return;
        }
        hear(args[1]);
        boolean wants = wish != 0 && visible && (taken || SystemClock.elapsedRealtime() - wishedAt < UNHEARD);
        taken |= wants;
        writer.println(ANSWER + (visible ? 1 : 0) + " " + (wants ? wish : 0) + " " + mode);
        if (visible) show();
    }

    /** Takes what the PC says, in hexadecimal digits: one thing on each line, and the last can have several. */
    private void hear(String digits) {
        String[] lines = text(digits).split("\n", 6);
        if (lines.length != 6 || !lines[0].equals(VERSION)) return;
        heard = true;
        heardAt = SystemClock.elapsedRealtime();
        pc = lines[1];
        adds = lines[2];
        if (!chosen && index(lines[3]) >= 0) mode = lines[3];
        if (!adds.equals("yes") && !mode.equals(MODES[0])) {
            mode = MODES[0];
            chosen = false;
        }
        // The PC does not ask while it shows something here. So this wish has come to an end.
        if (wish != 0 && lines[4].equals(Long.toString(wish))) wish = 0;
        note = lines[5].trim();
    }

    private static String text(String digits) {
        byte[] bytes = new byte[digits.length() / 2];
        for (int i = 0; i < bytes.length; i++) {
            int high = Character.digit(digits.charAt(2 * i), 16);
            int low = Character.digit(digits.charAt(2 * i + 1), 16);
            if (high < 0 || low < 0) return "";
            bytes[i] = (byte) (high << 4 | low);
        }
        return new String(bytes, StandardCharsets.UTF_8);
    }

    private static int index(String mode) {
        for (int i = 0; i < MODES.length; i++) {
            if (MODES[i].equals(mode)) return i;
        }
        return -1;
    }

    private void begin() {
        wish = System.currentTimeMillis();
        wishedAt = SystemClock.elapsedRealtime();
        taken = false;
        unanswered = false;
        note = "";
        show();
    }

    // ---- The screen ----

    private void show() {
        long now = SystemClock.elapsedRealtime();
        if (wish != 0 && now - wishedAt >= (taken ? SLOW : UNHEARD)) {
            wish = 0;
            unanswered = true;
        }
        boolean there = heard && now - heardAt < GONE || wish != 0;
        boolean debugging = there || Settings.Global.getInt(getContentResolver(), Settings.Global.ADB_ENABLED, 0) == 1;
        boolean cable = there || isPluggedIn();
        boolean developer = Settings.Global.getInt(
                getContentResolver(), Settings.Global.DEVELOPMENT_SETTINGS_ENABLED, 0) == 1;

        String all = there + "|" + debugging + cable + developer + "|" + pc + "|" + adds + "|" + mode + "|" + note + "|"
                + wish + "|" + unanswered;
        if (all.equals(shown)) return;
        shown = all;

        moai.setAlpha(there ? 1 : 0.5f);
        title.setText(there ? getString(R.string.connected, pc) : getString(R.string.lead));
        lead.setText(there ? R.string.choose : R.string.not_yet);
        steps.setVisibility(there ? View.GONE : View.VISIBLE);
        ready.setVisibility(there ? View.VISIBLE : View.GONE);
        foot.setVisibility(there ? View.VISIBLE : View.GONE);

        showStep(0, cable, R.string.step_cable, R.string.step_cable_how);
        showStep(1, debugging, R.string.step_debugging,
                developer ? R.string.step_debugging_how : R.string.step_developer_how);
        showStep(2, false, R.string.step_pc, R.string.step_pc_how);
        settings.setVisibility(debugging ? View.GONE : View.VISIBLE);

        boolean waits = wish != 0;
        for (int i = 0; i < MODES.length; i++) {
            boolean possible = i == 0 || adds.equals("yes");
            choice[i].setEnabled(possible && !waits);
            choice[i].setAlpha(possible ? 1 : 0.5f);
        }
        choices.check(choice[Math.max(0, index(mode))].getId());
        limit.setText(adds.equals("busy") ? R.string.busy : R.string.needs_driver);
        limit.setVisibility(adds.equals("yes") ? View.GONE : View.VISIBLE);
        start.setEnabled(!waits);
        start.setAlpha(waits ? 0.6f : 1);
        start.setText(waits ? R.string.starting : R.string.start);

        String wrong = !note.isEmpty() ? note : unanswered ? getString(R.string.no_answer) : "";
        trouble.setText(wrong);
        trouble.setVisibility(wrong.isEmpty() || waits ? View.GONE : View.VISIBLE);
    }

    /** Whether there is a computer at the other end of the cable, and not only a charger. */
    private boolean isPluggedIn() {
        Intent usb = registerReceiver(null, new IntentFilter("android.hardware.usb.action.USB_STATE"));
        return usb != null && usb.getBooleanExtra("connected", false);
    }

    private void showStep(int i, boolean done, int what, int how) {
        Step row = step[i];
        row.number.setText(done ? "✓" : Integer.toString(i + 1));
        row.number.setTextColor(getColor(done ? R.color.good : R.color.ink));
        row.number.setBackground(disc(done ? R.color.good_soft : R.color.quiet));
        row.what.setText(what);
        row.how.setText(how);
        row.how.setVisibility(done ? View.GONE : View.VISIBLE);
        row.all.setContentDescription(done ? getString(R.string.done, getString(what)) : null);
    }

    private void append(SpannableStringBuilder text, String more) {
        int from = text.length();
        text.append("\n").append(more);
        text.setSpan(new RelativeSizeSpan(0.9f), from, text.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        text.setSpan(new ForegroundColorSpan(getColor(R.color.ink_2)), from, text.length(),
                Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
    }

    /** Developer options, or where they are turned on. */
    private void openSettings() {
        boolean developer = Settings.Global.getInt(
                getContentResolver(), Settings.Global.DEVELOPMENT_SETTINGS_ENABLED, 0) == 1;
        for (String page : new String[] {
                developer ? Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS : Settings.ACTION_DEVICE_INFO_SETTINGS,
                Settings.ACTION_SETTINGS}) {
            try {
                startActivity(new Intent(page));
                inSettings = true;
                return;
            } catch (ActivityNotFoundException | SecurityException e) {
                // Not every device has each page.
            }
        }
    }

    // ---- Building it ----

    /** One of the things to do until the PC is there. */
    private static final class Step {
        LinearLayout all;
        TextView number;
        TextView what;
        TextView how;
    }

    private void build() {
        Configuration window = getResources().getConfiguration();
        boolean onItsSide = window.screenWidthDp >= 560 && window.screenHeightDp < 480;

        stage = new FrameLayout(this);
        moai = new ImageView(this);
        moai.setImageResource(R.drawable.moai);
        moai.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        View ledge = new View(this);
        LayerDrawable stone = new LayerDrawable(new Drawable[] {
                new ColorDrawable(getColor(R.color.ledge_front)), new ColorDrawable(getColor(R.color.ledge))});
        stone.setLayerInsetBottom(1, dp(LEDGE - 7));
        ledge.setBackground(stone);
        stage.addView(ledge, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, dp(LEDGE), Gravity.BOTTOM));
        int size = dp(onItsSide ? 200 : 168);
        FrameLayout.LayoutParams stands = new FrameLayout.LayoutParams(
                size, size, Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
        stands.topMargin = dp(16);
        stands.bottomMargin = dp(LEDGE - 4);
        stage.addView(moai, stands);
        // The picture has a little free space below the statue.
        moai.setTranslationY(size * 0.042f);

        LinearLayout column = column();
        column.setPadding(dp(20), dp(20), dp(20), dp(24));
        title = text(26, R.color.ink);
        title.setTypeface(getResources().getFont(R.font.seed));
        title.setAccessibilityHeading(true);
        title.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        column.addView(title, wide(0));
        lead = text(15, R.color.ink_2);
        column.addView(lead, wide(4));
        trouble = text(15, R.color.danger);
        trouble.setPadding(dp(16), dp(12), dp(16), dp(12));
        trouble.setBackground(box(R.color.danger_soft, 14));
        trouble.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        column.addView(trouble, wide(16));

        steps = card(column());
        for (int i = 0; i < step.length; i++) {
            step[i] = new Step();
            steps.addView(buildStep(step[i], i == 1), wide(0));
        }
        column.addView(steps, wide(20));

        ready = column();
        choices = new RadioGroup(this);
        for (int i = 0; i < MODES.length; i++) {
            choice[i] = buildChoice(i);
            choices.addView(choice[i], new RadioGroup.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        }
        ready.addView(card(choices), wide(0));
        // The ground of the chosen one divides them.
        choices.setShowDividers(LinearLayout.SHOW_DIVIDER_NONE);
        limit = text(14, R.color.ink_2);
        ready.addView(limit, wide(12));
        column.addView(ready, wide(20));

        LinearLayout go = column();
        go.setPadding(dp(20), dp(12), dp(20), dp(12));
        start = button(R.string.start, R.color.accent, R.color.accent_ink);
        start.setTextSize(17);
        start.setMinHeight(dp(54));
        start.setOnClickListener(view -> begin());
        go.addView(start, wide(0));
        TextView stop = text(13, R.color.ink_2);
        stop.setText(R.string.how_to_stop);
        stop.setGravity(Gravity.CENTER);
        go.addView(stop, wide(8));

        ScrollView scrolls = new ScrollView(this);
        scrolls.addView(middle(column));
        View line = new View(this);
        line.setBackgroundColor(getColor(R.color.line));
        foot = column();
        foot.addView(line, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(1)));
        foot.addView(middle(go), wide(0));

        LinearLayout page = column();
        LinearLayout all = page;
        if (onItsSide) {
            all = new LinearLayout(this);
            all.addView(stage, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 2));
            all.addView(page, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 3));
        } else {
            page.addView(stage, wide(0));
        }
        page.addView(scrolls, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
        page.addView(foot, wide(0));
        all.setBackgroundColor(getColor(R.color.surface));
        // The colours go to the edges of the screen, and what is on them stays clear of the bars and the camera.
        all.setOnApplyWindowInsetsListener((view, insets) -> {
            Insets bars = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            stage.setPadding(bars.left, bars.top, onItsSide ? 0 : bars.right, 0);
            scrolls.setPadding(onItsSide ? 0 : bars.left, onItsSide ? bars.top : 0, bars.right, 0);
            foot.setPadding(onItsSide ? 0 : bars.left, 0, bars.right, 0);
            page.setPadding(0, 0, 0, bars.bottom);
            return WindowInsets.CONSUMED;
        });
        reachEdges();
        setContentView(all);
    }

    /** Android 15 and later do this anyway, and call it outdated. Those before have to be told. */
    @SuppressWarnings("deprecation")
    private void reachEdges() {
        getWindow().setDecorFitsSystemWindows(false);
    }

    private View buildStep(Step row, boolean hasButton) {
        row.all = new LinearLayout(this);
        row.all.setPadding(dp(16), dp(14), dp(16), dp(14));
        row.all.setScreenReaderFocusable(true);
        row.number = text(14, R.color.ink);
        row.number.setTypeface(Typeface.DEFAULT_BOLD);
        row.number.setGravity(Gravity.CENTER);
        row.all.addView(row.number, new LinearLayout.LayoutParams(dp(28), dp(28)));
        LinearLayout words = column();
        row.what = text(16, R.color.ink);
        row.what.setTypeface(getResources().getFont(R.font.seed));
        words.addView(row.what, wide(2));
        row.how = text(14, R.color.ink_2);
        words.addView(row.how, wide(2));
        if (hasButton) {
            settings = button(R.string.open_settings, R.color.quiet, R.color.ink);
            settings.setOnClickListener(view -> openSettings());
            words.addView(settings, wide(10));
        }
        LinearLayout.LayoutParams beside = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1);
        beside.setMarginStart(dp(14));
        row.all.addView(words, beside);
        return row.all;
    }

    private RadioButton buildChoice(int i) {
        RadioButton button = new RadioButton(this);
        button.setId(View.generateViewId());
        SpannableStringBuilder text = new SpannableStringBuilder(getString(NAMES[i]));
        text.setSpan(new StyleSpan(Typeface.BOLD), 0, text.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        append(text, getString(MEANINGS[i]));
        button.setText(text);
        button.setTextSize(16);
        button.setTextColor(getColor(R.color.ink));
        int[][] states = {{android.R.attr.state_checked}, {}};
        button.setButtonTintList(new ColorStateList(
                states, new int[] {getColor(R.color.accent), getColor(R.color.ink_2)}));
        // The mark is as far from the edge as the text of the steps.
        button.setButtonDrawable(new InsetDrawable(button.getButtonDrawable(), dp(8), 0, 0, 0));
        button.setPadding(dp(8), dp(14), dp(16), dp(14));
        StateListDrawable ground = new StateListDrawable();
        ground.addState(states[0], new ColorDrawable(getColor(R.color.accent_soft)));
        ground.addState(states[1], new ColorDrawable(Color.TRANSPARENT));
        button.setBackground(pressable(ground, new ColorDrawable(Color.WHITE)));
        button.setOnClickListener(view -> {
            mode = MODES[i];
            chosen = true;
        });
        return button;
    }

    private LinearLayout column() {
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        return column;
    }

    /** Things that belong together, with a line between them. */
    private <T extends LinearLayout> T card(T rows) {
        GradientDrawable line = new GradientDrawable();
        line.setColor(getColor(R.color.line));
        line.setSize(1, dp(1));
        rows.setDividerDrawable(line);
        rows.setShowDividers(LinearLayout.SHOW_DIVIDER_MIDDLE);
        rows.setBackground(box(R.color.raised, 16));
        rows.setDividerPadding(dp(16));
        // What is in it is cut off where the corners are round.
        rows.setClipToOutline(true);
        return rows;
    }

    /** `what`, not wider than can be read well, in the middle. */
    private View middle(View what) {
        FrameLayout middle = new FrameLayout(this);
        middle.addView(what, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        middle.addOnLayoutChangeListener((view, left, top, right, bottom, l, t, r, b) -> {
            int side = Math.max(0, (right - left - view.getPaddingLeft() - dp(560)) / 2);
            if (view.getPaddingLeft() == side) return;
            view.post(() -> view.setPadding(side, 0, side, 0));
        });
        return middle;
    }

    private TextView text(int size, int colour) {
        TextView view = new TextView(this);
        view.setTextSize(size);
        view.setTextColor(getColor(colour));
        view.setLineSpacing(0, 1.15f);
        return view;
    }

    private Button button(int words, int ground, int ink) {
        Button button = new Button(this);
        button.setText(words);
        button.setAllCaps(false);
        button.setTextSize(16);
        button.setTextColor(getColor(ink));
        button.setMinHeight(dp(48));
        button.setStateListAnimator(null);
        button.setBackground(pressable(box(ground, 12), null));
        return button;
    }

    private Drawable pressable(Drawable ground, Drawable where) {
        return new RippleDrawable(ColorStateList.valueOf(getColor(R.color.ripple)), ground, where);
    }

    private GradientDrawable box(int ground, int round) {
        GradientDrawable box = new GradientDrawable();
        box.setColor(getColor(ground));
        box.setCornerRadius(dp(round));
        return box;
    }

    private Drawable disc(int ground) {
        GradientDrawable disc = new GradientDrawable();
        disc.setShape(GradientDrawable.OVAL);
        disc.setColor(getColor(ground));
        return disc;
    }

    private static LinearLayout.LayoutParams below(int margin) {
        LinearLayout.LayoutParams place = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        place.topMargin = margin;
        return place;
    }

    private LinearLayout.LayoutParams wide(int margin) {
        return below(dp(margin));
    }

    private int dp(int points) {
        return Math.round(points * getResources().getDisplayMetrics().density);
    }
}

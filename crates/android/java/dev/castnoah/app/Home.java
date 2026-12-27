package dev.castnoah.app;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.res.ColorStateList;
import android.graphics.Insets;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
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

    private TextView status;
    private LinearLayout steps;
    private final TextView[] stepTexts = new TextView[3];
    private Button settings;
    private LinearLayout ready;
    private RadioGroup choices;
    private final RadioButton[] choice = new RadioButton[MODES.length];
    private TextView limit;
    private Button start;
    private TextView trouble;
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

        status.setText(there ? getString(R.string.connected, pc) : getString(R.string.not_yet));
        status.setTextColor(getColor(there ? R.color.live : R.color.ink_2));
        steps.setVisibility(there ? View.GONE : View.VISIBLE);
        ready.setVisibility(there ? View.VISIBLE : View.GONE);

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
        SpannableStringBuilder text = new SpannableStringBuilder();
        text.append(done ? "✓  " : (i + 1) + "  ").append(getString(what));
        text.setSpan(new StyleSpan(Typeface.BOLD), 0, text.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        if (done) {
            text.setSpan(new ForegroundColorSpan(getColor(R.color.live)), 0, text.length(),
                    Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        } else {
            append(text, getString(how));
        }
        stepTexts[i].setText(text);
        stepTexts[i].setContentDescription(done ? getString(R.string.done, getString(what)) : null);
    }

    private void append(SpannableStringBuilder text, String more) {
        int from = text.length();
        text.append("\n").append(more);
        text.setSpan(new RelativeSizeSpan(0.875f), from, text.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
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

    private void build() {
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        column.setPadding(dp(20), dp(20), dp(20), dp(24));

        ImageView moai = new ImageView(this);
        moai.setImageResource(R.drawable.moai);
        moai.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        LinearLayout.LayoutParams place = new LinearLayout.LayoutParams(dp(112), dp(112));
        place.gravity = Gravity.CENTER_HORIZONTAL;
        column.addView(moai, place);

        TextView title = text(22, R.color.ink);
        title.setText(R.string.lead);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setGravity(Gravity.CENTER);
        title.setAccessibilityHeading(true);
        column.addView(title, wide(8));
        status = text(16, R.color.ink_2);
        status.setGravity(Gravity.CENTER);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        column.addView(status, wide(6));

        steps = new LinearLayout(this);
        steps.setOrientation(LinearLayout.VERTICAL);
        for (int i = 0; i < stepTexts.length; i++) {
            stepTexts[i] = text(16, R.color.ink);
            stepTexts[i].setPadding(dp(16), dp(14), dp(16), dp(14));
            stepTexts[i].setBackground(box(R.color.field, R.color.line));
            steps.addView(stepTexts[i], wide(10));
            if (i == 1) {
                settings = button(R.string.open_settings, R.color.field, R.color.ink, R.color.line);
                settings.setOnClickListener(view -> openSettings());
                steps.addView(settings, wide(8));
            }
        }
        column.addView(steps, wide(14));

        ready = new LinearLayout(this);
        ready.setOrientation(LinearLayout.VERTICAL);
        choices = new RadioGroup(this);
        for (int i = 0; i < MODES.length; i++) {
            final String chosenMode = MODES[i];
            RadioButton button = new RadioButton(this);
            button.setId(View.generateViewId());
            SpannableStringBuilder text = new SpannableStringBuilder(getString(NAMES[i]));
            text.setSpan(new StyleSpan(Typeface.BOLD), 0, text.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            append(text, getString(MEANINGS[i]));
            button.setText(text);
            button.setTextSize(16);
            button.setTextColor(getColor(R.color.ink));
            button.setButtonTintList(new ColorStateList(new int[][] {{android.R.attr.state_checked}, {}},
                    new int[] {getColor(R.color.accent), getColor(R.color.ink_2)}));
            button.setPadding(dp(10), dp(12), dp(16), dp(12));
            button.setBackground(pressable(box(R.color.field, R.color.line)));
            button.setOnClickListener(view -> {
                mode = chosenMode;
                chosen = true;
            });
            choice[i] = button;
            RadioGroup.LayoutParams row = new RadioGroup.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            row.topMargin = dp(10);
            choices.addView(button, row);
        }
        ready.addView(choices, wide(0));
        limit = text(14, R.color.ink_2);
        ready.addView(limit, wide(10));
        trouble = text(15, R.color.danger);
        trouble.setPadding(dp(16), dp(12), dp(16), dp(12));
        trouble.setBackground(box(R.color.danger_soft, R.color.danger_soft));
        trouble.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        ready.addView(trouble, wide(14));
        start = button(R.string.start, R.color.accent, R.color.accent_ink, R.color.accent);
        start.setTextSize(18);
        start.setMinHeight(dp(56));
        start.setOnClickListener(view -> begin());
        ready.addView(start, wide(16));
        TextView stop = text(14, R.color.ink_2);
        stop.setText(R.string.how_to_stop);
        stop.setGravity(Gravity.CENTER);
        ready.addView(stop, wide(10));
        column.addView(ready, wide(8));

        int width = Math.min(getResources().getDisplayMetrics().widthPixels, dp(520));
        FrameLayout middle = new FrameLayout(this);
        middle.addView(column, new FrameLayout.LayoutParams(
                width, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.CENTER_HORIZONTAL));
        // It turns without being built anew.
        middle.addOnLayoutChangeListener((view, left, top, right, bottom, l, t, r, b) -> {
            int now = Math.min(right - left, dp(520));
            if (now > 0 && column.getLayoutParams().width != now) {
                column.getLayoutParams().width = now;
                column.post(column::requestLayout);
            }
        });
        ScrollView all = new ScrollView(this);
        all.setFillViewport(true);
        all.setBackgroundColor(getColor(R.color.sky));
        all.addView(middle);
        all.setOnApplyWindowInsetsListener((view, insets) -> {
            Insets bars = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            return WindowInsets.CONSUMED;
        });
        setContentView(all);
    }

    private TextView text(int size, int colour) {
        TextView view = new TextView(this);
        view.setTextSize(size);
        view.setTextColor(getColor(colour));
        view.setLineSpacing(0, 1.15f);
        return view;
    }

    private Button button(int words, int ground, int ink, int line) {
        Button button = new Button(this);
        button.setText(words);
        button.setAllCaps(false);
        button.setTextSize(16);
        button.setTextColor(getColor(ink));
        button.setMinHeight(dp(48));
        button.setStateListAnimator(null);
        button.setBackground(pressable(box(ground, line)));
        return button;
    }

    private Drawable pressable(Drawable ground) {
        return new RippleDrawable(ColorStateList.valueOf(getColor(R.color.ripple)), ground, null);
    }

    private GradientDrawable box(int ground, int line) {
        GradientDrawable box = new GradientDrawable();
        box.setColor(getColor(ground));
        box.setStroke(dp(1), getColor(line));
        box.setCornerRadius(dp(12));
        return box;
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

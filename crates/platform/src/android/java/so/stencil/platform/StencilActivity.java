package so.stencil.platform;

import android.app.NativeActivity;
import android.content.Context;
import android.content.Intent;
import android.graphics.Insets;
import android.graphics.Rect;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputType;
import android.text.Selection;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.view.WindowInsets;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.view.inputmethod.SurroundingText;
import android.view.inputmethod.TextAttribute;
import android.view.inputmethod.TextSnapshot;
import java.text.BreakIterator;

/**
 * NativeActivity's surface and input queue, with an editor only for IME input and a
 * pre-draw gate that keeps the launch screen until the first native frame presented.
 */
public final class StencilActivity extends NativeActivity {
    private static final int COMMIT = 0;
    private static final int PREEDIT = 1;
    private static final int DELETE = 2;
    private static final int COMMAND = 3;
    private static final int KEY_DOWN = 4;
    private static final int KEY_UP = 5;
    private static final int KEY_REPEAT = 6;
    // Committed text an input connection keeps to measure deletions in (UTF-16 units).
    private static final int COMMITTED_TAIL = 256;
    // Most characters taken back from committed text at once (ime.rs MAX_DELETE).
    private static final int MAX_UNCOMMIT = 64;
    // The input method's offset of the cursor when a connection starts. The native
    // document isn't mirrored: text the connection doesn't know reads as PAD, so the
    // input method sees text on both sides of the cursor to move over.
    private static final int ORIGIN = 1 << 16;
    private static final char PAD = ' ';
    // Most arrow presses one cursor move replays; a longer jump is one Home or End.
    private static final int MAX_CURSOR_KEYS = 64;

    // NativeActivity can initialize Rust inside super.onCreate, before editor exists.
    private long generation;
    private boolean inputEnabled;
    private boolean keyboardRequested;
    // The insets last pushed to native code (UI thread only).
    private boolean insetsPushed;
    private boolean keyboardVisible;
    private int backGestureLeft;
    private int backGestureRight;
    // The first native frame presented: the launch screen may go (UI thread only).
    private boolean presented;
    private EditorView editor;
    private View nativeContent;
    // Native code registered nativeOpenUrl (UI thread only); until then, the
    // launch link waits here.
    private boolean nativeReady;
    private String pendingUrl;
    // The last intent whose link was forwarded: each delivery opens once.
    private Intent forwarded;

    private static native void nativeEdit(
            long generation, int kind, String text, int start, int end);

    private static native void nativeInsets(
            boolean keyboardVisible, int backGestureLeft, int backGestureRight);

    private static native void nativeOpenUrl(String url);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        View decor = getWindow().getDecorView();
        decor.getViewTreeObserver().addOnPreDrawListener(new ViewTreeObserver.OnPreDrawListener() {
            @Override
            public boolean onPreDraw() {
                // Layout and native-surface creation still run; only the framework's
                // draw-complete report (and with it the launch screen's dismissal) waits.
                if (!presented) {
                    return false;
                }
                decor.getViewTreeObserver().removeOnPreDrawListener(this);
                return true;
            }
        });
        ViewGroup content = findViewById(android.R.id.content);
        nativeContent = content.getChildAt(0);
        editor = new EditorView();
        // Do not replace NativeActivity's content view or take its surface/input queue.
        addContentView(editor, new ViewGroup.LayoutParams(1, 1));
        editor.getViewTreeObserver().addOnGlobalLayoutListener(() -> {
            WindowInsets insets = editor.getRootWindowInsets();
            boolean keyboard = insets != null && (Build.VERSION.SDK_INT >= 30
                    ? insets.isVisible(WindowInsets.Type.ime())
                    : insets.getSystemWindowInsetBottom() > insets.getStableInsetBottom());
            int left = 0;
            int right = 0;
            if (insets != null && Build.VERSION.SDK_INT >= 29) {
                Insets gestures = insets.getSystemGestureInsets();
                left = gestures.left;
                right = gestures.right;
            }
            // Native input reads its own copy on every touch down and Back press:
            // push only changes rather than have it call into Java per event.
            if (insetsPushed && keyboard == keyboardVisible
                    && left == backGestureLeft && right == backGestureRight) {
                return;
            }
            insetsPushed = true;
            keyboardVisible = keyboard;
            backGestureLeft = left;
            backGestureRight = right;
            nativeInsets(keyboard, left, right);
        });
        applyTextInput(true);
        // A recreated activity or a launch from Recents carries the link it
        // already opened.
        if (savedInstanceState == null) {
            forwardUrl(getIntent());
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        forwardUrl(intent);
    }

    /** Hands a VIEW intent's link to native code, once per delivery (UI thread). */
    private void forwardUrl(Intent intent) {
        if (intent == null || intent == forwarded
                || !Intent.ACTION_VIEW.equals(intent.getAction())
                || (intent.getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) {
            return;
        }
        Uri data = intent.getData();
        if (data == null) {
            return;
        }
        forwarded = intent;
        String url = data.toString();
        if (nativeReady) {
            nativeOpenUrl(url);
        } else {
            pendingUrl = url;
        }
    }

    /** Called by native code on the UI thread once nativeOpenUrl is registered. */
    public void nativeOpenUrlReady() {
        nativeReady = true;
        if (pendingUrl != null) {
            String url = pendingUrl;
            pendingUrl = null;
            nativeOpenUrl(url);
        }
    }

    /** Called by native code on the UI thread once the first native frame presented. */
    public void firstFramePresented() {
        presented = true;
        getWindow().getDecorView().invalidate();
    }

    /** Called on the UI thread; an unchanged session never restarts composition. */
    public void setTextInput(long nextGeneration, boolean enabled, boolean showKeyboard) {
        boolean restart = generation != nextGeneration || inputEnabled != enabled;
        if (!restart && keyboardRequested == showKeyboard && !showKeyboard) {
            return;
        }
        if (restart && editor != null) {
            editor.cancelConnection();
        }
        generation = nextGeneration;
        inputEnabled = enabled;
        keyboardRequested = showKeyboard;
        if (editor != null) {
            applyTextInput(restart);
        }
    }

    private InputMethodManager inputMethodManager() {
        return (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
    }

    private void focusEditor(InputMethodManager manager) {
        editor.setFocusableInTouchMode(true);
        editor.requestFocus();
        manager.restartInput(editor);
    }

    private void applyTextInput(boolean restart) {
        InputMethodManager manager = inputMethodManager();
        if (inputEnabled) {
            if (restart || !editor.hasFocus()) {
                focusEditor(manager);
            }
            if (keyboardRequested) {
                // A new view/connection may not yet be attached or served by the IME.
                editor.post(() -> {
                    if (inputEnabled && keyboardRequested
                            && editor.hasFocus() && editor.hasWindowFocus()) {
                        inputMethodManager().showSoftInput(editor, InputMethodManager.SHOW_IMPLICIT);
                    }
                });
            } else {
                manager.hideSoftInputFromWindow(editor.getWindowToken(), 0);
            }
        } else {
            editor.cancelConnection();
            editor.setFocusable(false);
            editor.clearFocus();
            if (restart) {
                nativeContent.requestFocus();
                manager.restartInput(editor);
            }
            manager.hideSoftInputFromWindow(editor.getWindowToken(), 0);
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        if (!hasFocus && editor != null) {
            editor.cancelConnection();
        }
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && editor != null && inputEnabled) {
            applyTextInput(true);
        }
    }

    @Override
    protected void onDestroy() {
        if (editor != null) {
            editor.cancelConnection();
        }
        inputEnabled = false;
        keyboardRequested = false;
        super.onDestroy();
    }

    private final class EditorView extends View {
        private EditorConnection connection;

        EditorView() {
            super(StencilActivity.this);
            setTag("stencil-input");
            setFocusable(false);
            setWillNotDraw(true);
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
            setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            return false;
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return inputEnabled;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo info) {
            if (!inputEnabled || !hasFocus() || !hasWindowFocus()) {
                return null;
            }
            info.inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            // Only the text being typed is mirrored, not a document to extract.
            info.imeOptions = EditorInfo.IME_ACTION_NONE | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_FULLSCREEN;
            info.initialSelStart = ORIGIN;
            info.initialSelEnd = ORIGIN;
            info.initialCapsMode = 0;
            connection = new EditorConnection(this, generation);
            return connection;
        }

        @Override
        protected void onFocusChanged(boolean focused, int direction, Rect previous) {
            if (!focused) {
                cancelConnection();
            }
            super.onFocusChanged(focused, direction, previous);
            if (!focused) {
                // Resizing for a different keyboard can clear Android view focus
                // while the native field stays focused. Restore it after layout,
                // without showing a keyboard the user may have just dismissed.
                post(() -> {
                    if (inputEnabled && hasWindowFocus() && !hasFocus()) {
                        focusEditor(inputMethodManager());
                    }
                });
            }
        }

        void cancelConnection() {
            if (connection != null) {
                connection.cancel();
                connection = null;
            }
        }
    }

    private final class EditorConnection extends BaseInputConnection {
        private final EditorView view;
        private final long session;
        private final Editable composing = Editable.Factory.getInstance().newEditable("");
        // The latest text this connection committed (at most COMMITTED_TAIL UTF-16
        // units), ending where the editable starts. Input methods count deletions in
        // text they committed even though the editable never shows it; their units
        // convert to characters over it, so deleting one emoji is one native
        // Backspace. It is also the text before the cursor they read, re-mark and
        // replace (Gboard autocorrects a word typed without composing that way).
        private final StringBuilder committed = new StringBuilder();
        // Where the editable starts in the input method's offsets (UTF-16 units):
        // ORIGIN plus what this connection committed, less what it deleted.
        // Selections are reported and offsets taken in these coordinates, as in
        // a whole document.
        private int base = ORIGIN;
        private boolean valid = true;
        private boolean preeditReported;
        private int batchDepth;
        private boolean selectionDirty;

        EditorConnection(EditorView view, long session) {
            super(view, true);
            this.view = view;
            this.session = session;
            Selection.setSelection(composing, 0);
        }

        private boolean isCurrent() {
            // Android may ask for a new connection without serving it yet.
            // The previous one remains usable until closeConnection or blur.
            return valid && inputEnabled && session == generation;
        }

        private boolean isActive() {
            return isCurrent() && view.hasFocus() && view.hasWindowFocus();
        }

        @Override
        public Editable getEditable() {
            return isActive() ? composing : null;
        }

        private void clearComposing() {
            composing.clear();
            composing.clearSpans();
            Selection.setSelection(composing, 0);
        }

        void cancel() {
            if (isCurrent() && preeditReported) {
                nativeEdit(session, PREEDIT, "", 0, 0);
            }
            valid = false;
            preeditReported = false;
            selectionDirty = false;
            batchDepth = 0;
            clearComposing();
        }

        @Override
        public void closeConnection() {
            // BaseInputConnection closes by finishing composition: invalidate first so
            // losing focus/restarting input never commits into the next native field.
            cancel();
            super.closeConnection();
        }

        @Override
        public boolean beginBatchEdit() {
            if (!isActive()) {
                return false;
            }
            batchDepth++;
            return true;
        }

        @Override
        public boolean endBatchEdit() {
            if (!isActive() || batchDepth == 0) {
                return false;
            }
            batchDepth--;
            if (batchDepth == 0 && selectionDirty) {
                updateSelection();
            }
            return batchDepth > 0;
        }

        private void updateSelection() {
            selectionDirty = true;
            if (batchDepth == 0) {
                int candidatesStart = getComposingSpanStart(composing);
                int candidatesEnd = getComposingSpanEnd(composing);
                inputMethodManager().updateSelection(view,
                        base + Selection.getSelectionStart(composing),
                        base + Selection.getSelectionEnd(composing),
                        candidatesStart < 0 ? -1 : base + candidatesStart,
                        candidatesEnd < 0 ? -1 : base + candidatesEnd);
                selectionDirty = false;
            }
        }

        private void reportPreedit() {
            nativeEdit(session, PREEDIT, composing.toString(),
                    Selection.getSelectionStart(composing), Selection.getSelectionEnd(composing));
            preeditReported = composing.length() != 0;
            updateSelection();
        }

        private void commit(String text) {
            clearComposing();
            preeditReported = false;
            nativeEdit(session, PREEDIT, "", 0, 0);
            if (!text.isEmpty()) {
                nativeEdit(session, COMMIT, text, 0, 0);
                base += text.length();
                committed.append(text);
                int excess = committed.length() - COMMITTED_TAIL;
                if (excess > 0) {
                    // Never keep the low half of a surrogate pair at the start.
                    if (Character.isLowSurrogate(committed.charAt(excess))) {
                        excess++;
                    }
                    committed.delete(0, excess);
                }
            }
            updateSelection();
        }

        /**
         * Removes the characters (grapheme clusters) that the last {@code count} units
         * (UTF-16 units, or code points) of the committed tail touch and returns how
         * many native Backspaces delete them: one per character, plus one per unit
         * reaching past the tail, which no mirror can measure. The editable then
         * starts that much earlier.
         */
        private int takeCommitted(int count, boolean codePoints) {
            int end = committed.length();
            int start = end;
            int left = count;
            while (left > 0 && start > 0) {
                int codePoint = Character.codePointBefore(committed, start);
                start -= Character.charCount(codePoint);
                left -= codePoints ? 1 : Character.charCount(codePoint);
            }
            int characters = Math.max(0, left);
            int first = start;
            if (start != end) {
                BreakIterator clusters = BreakIterator.getCharacterInstance();
                clusters.setText(committed.toString());
                first = clusters.isBoundary(start) ? start : clusters.preceding(start);
                for (int at = first; at < end; at = clusters.following(at)) {
                    characters++;
                }
                committed.delete(first, end);
            }
            int units = end - first + Math.max(0, left);
            if (units != 0 && base != 0) {
                base = Math.max(0, base - units);
                updateSelection();
            }
            return characters;
        }

        /**
         * Takes committed text from input method offset {@code start} to the editable
         * back into it, deleting it natively with one Backspace per character, so an
         * input method can re-mark or replace a word it already committed. Only the
         * committed tail is known; text before it stays.
         */
        private void uncommit(int start) {
            int known = base - committed.length();
            int from = Math.max(start, known) - known;
            if (from >= committed.length()) {
                return;
            }
            String tail = committed.toString();
            BreakIterator clusters = BreakIterator.getCharacterInstance();
            clusters.setText(tail);
            if (!clusters.isBoundary(from)) {
                from = clusters.preceding(from);
            }
            int characters = 0;
            for (int at = from; at < tail.length(); at = clusters.following(at)) {
                characters++;
            }
            if (characters > MAX_UNCOMMIT) {
                // The native side replays only so many Backspaces at once.
                return;
            }
            String text = tail.substring(from);
            int selectionStart = Selection.getSelectionStart(composing);
            int selectionEnd = Selection.getSelectionEnd(composing);
            committed.setLength(from);
            base -= text.length();
            nativeEdit(session, DELETE, "", characters, 0);
            composing.insert(0, text);
            Selection.setSelection(composing, selectionStart + text.length(),
                    selectionEnd + text.length());
        }

        /**
         * Starts the editable at input method offset {@code offset} after the native
         * cursor moved there over existing text: the committed tail keeps only what
         * still lies before it. Call with the editable empty.
         */
        void rebase(int offset) {
            int target = Math.max(0, offset);
            int keep = committed.length() - (base - target);
            if (target <= base && keep >= 0
                    && (keep == 0 || !Character.isHighSurrogate(committed.charAt(keep - 1)))) {
                committed.setLength(keep);
            } else {
                committed.setLength(0);
            }
            base = target;
            updateSelection();
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            if (!isActive()) {
                return false;
            }
            // Apply the replacement to the composing range/selection first: an
            // IME may commit part of a buffer with unmarked text on either side.
            // Full-editor mode does not synthesize printable key events.
            beginBatchEdit();
            super.commitText(text, newCursorPosition);
            commit(composing.toString());
            endBatchEdit();
            return true;
        }

        // Android 14's replacement API bypasses BaseInputConnection.commitText. Its
        // range may start in committed text: Gboard replaces a word it autocorrects.
        @Override
        public boolean replaceText(int start, int end, CharSequence text,
                int newCursorPosition, TextAttribute attributes) {
            if (!isActive()) {
                return false;
            }
            int low = Math.min(start, end);
            int high = Math.max(start, end);
            beginBatchEdit();
            if (low >= 0 && low < base) {
                uncommit(low);
            }
            boolean replaced = super.replaceText(local(low), local(high), text,
                    newCursorPosition, attributes);
            if (replaced) {
                commit(composing.toString());
            }
            endBatchEdit();
            return replaced;
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            if (!isActive()) {
                return false;
            }
            beginBatchEdit();
            super.setComposingText(text, newCursorPosition);
            reportPreedit();
            endBatchEdit();
            return true;
        }

        @Override
        public boolean finishComposingText() {
            if (!isActive()) {
                return false;
            }
            if (composing.length() != 0 || preeditReported) {
                commit(composing.toString());
            }
            return true;
        }

        /** The editable offset of input method offset {@code offset}, clamped into it. */
        private int local(int offset) {
            return Math.max(0, Math.min(offset - base, composing.length()));
        }

        /**
         * Up to {@code n} UTF-16 units before the cursor: the editable's, then the
         * committed tail's, then PAD for native text the connection doesn't know,
         * as far back as offset 0.
         */
        private String textBefore(int n) {
            int cursor = Math.min(Selection.getSelectionStart(composing),
                    Selection.getSelectionEnd(composing));
            int count = Math.max(0, Math.min(n, base + cursor));
            int fromEditable = Math.min(count, cursor);
            int fromCommitted = Math.min(count - fromEditable, committed.length());
            StringBuilder text = new StringBuilder(count);
            for (int pad = count - fromEditable - fromCommitted; pad > 0; pad--) {
                text.append(PAD);
            }
            text.append(committed, committed.length() - fromCommitted, committed.length());
            text.append(composing, cursor - fromEditable, cursor);
            // Never start with the low half of a surrogate pair.
            if (text.length() != 0 && Character.isLowSurrogate(text.charAt(0))) {
                text.deleteCharAt(0);
            }
            return text.toString();
        }

        /**
         * Up to {@code n} UTF-16 units after the cursor: the editable's, then PAD for
         * native text the connection doesn't know (at most ORIGIN units).
         */
        private String textAfter(int n) {
            int cursor = Math.max(Selection.getSelectionStart(composing),
                    Selection.getSelectionEnd(composing));
            int count = Math.max(0, Math.min(n, ORIGIN));
            int fromEditable = Math.min(count, composing.length() - cursor);
            StringBuilder text = new StringBuilder(count);
            text.append(composing, cursor, cursor + fromEditable);
            // Never end with the high half of a surrogate pair.
            if (fromEditable != 0 && Character.isHighSurrogate(text.charAt(fromEditable - 1))
                    && cursor + fromEditable < composing.length()) {
                text.setLength(fromEditable - 1);
                return text.toString();
            }
            for (int pad = count - fromEditable; pad > 0; pad--) {
                text.append(PAD);
            }
            return text.toString();
        }

        @Override
        public CharSequence getTextBeforeCursor(int length, int flags) {
            return isActive() ? textBefore(length) : null;
        }

        @Override
        public CharSequence getTextAfterCursor(int length, int flags) {
            return isActive() ? textAfter(length) : null;
        }

        @Override
        public SurroundingText getSurroundingText(int beforeLength, int afterLength, int flags) {
            if (!isActive()) {
                return null;
            }
            int a = Math.min(Selection.getSelectionStart(composing),
                    Selection.getSelectionEnd(composing));
            int b = Math.max(Selection.getSelectionStart(composing),
                    Selection.getSelectionEnd(composing));
            String before = textBefore(beforeLength);
            String text = before + composing.subSequence(a, b) + textAfter(afterLength);
            return new SurroundingText(text, before.length(), before.length() + b - a,
                    base + a - before.length());
        }

        @Override
        public TextSnapshot takeSnapshot() {
            // The base snapshot's text comes from getSurroundingText; only its
            // composing range is in editable offsets.
            TextSnapshot snapshot = super.takeSnapshot();
            if (snapshot == null || snapshot.getCompositionStart() < 0) {
                return snapshot;
            }
            return new TextSnapshot(snapshot.getSurroundingText(),
                    base + snapshot.getCompositionStart(), base + snapshot.getCompositionEnd(),
                    snapshot.getCursorCapsMode());
        }

        private int floorBoundary(int offset) {
            if (offset > 0 && offset < composing.length()
                    && Character.isHighSurrogate(composing.charAt(offset - 1))
                    && Character.isLowSurrogate(composing.charAt(offset))) {
                return offset - 1;
            }
            return offset;
        }

        private int ceilBoundary(int offset) {
            return floorBoundary(offset) == offset ? offset : offset + 1;
        }

        @Override
        public boolean setSelection(int start, int end) {
            if (!isActive()) {
                return false;
            }
            if (start < 0 || end < 0) {
                return true;
            }
            int length = composing.length();
            start -= base;
            end -= base;
            if (start < 0 || end < 0 || start > length || end > length) {
                // A cursor placed in native text (Gboard's space-bar swipe, its
                // editing arrows) moves there with arrow keys. A range there can't
                // be selected: Gboard's backspace swipe would delete text no one sees.
                if (start == end) {
                    moveCursor(base + start);
                }
                return true;
            }
            if (start == end) {
                start = end = floorBoundary(start);
            } else if (start < end) {
                start = floorBoundary(start);
                end = ceilBoundary(end);
            } else {
                start = ceilBoundary(start);
                end = floorBoundary(end);
            }
            super.setSelection(start, end);
            reportPreedit();
            return true;
        }

        /**
         * Moves the native cursor to input method offset {@code offset} outside the
         * editable with arrow keys, as a terminal needs: one press per character of
         * the committed tail crossed, one per unit of text the connection doesn't
         * know, or a single Home or End for a jump longer than MAX_CURSOR_KEYS.
         */
        private void moveCursor(int offset) {
            beginBatchEdit();
            // The input method's offsets stay valid: committing keeps the text in place.
            finishComposingText();
            int target = offset;
            int presses;
            int key;
            if (target < base) {
                key = KeyEvent.KEYCODE_DPAD_LEFT;
                int known = base - committed.length();
                presses = Math.max(0, known - target);
                int from = Math.max(target, known) - known;
                if (from < committed.length()) {
                    String tail = committed.toString();
                    BreakIterator clusters = BreakIterator.getCharacterInstance();
                    clusters.setText(tail);
                    if (!clusters.isBoundary(from)) {
                        from = clusters.preceding(from);
                        target = known + from;
                    }
                    for (int at = from; at < tail.length(); at = clusters.following(at)) {
                        presses++;
                    }
                }
            } else {
                key = KeyEvent.KEYCODE_DPAD_RIGHT;
                presses = target - base;
            }
            if (presses > MAX_CURSOR_KEYS) {
                key = key == KeyEvent.KEYCODE_DPAD_LEFT
                        ? KeyEvent.KEYCODE_MOVE_HOME : KeyEvent.KEYCODE_MOVE_END;
                presses = 1;
            }
            for (int press = 0; press < presses; press++) {
                nativeEdit(session, KEY_DOWN, "", key, 0);
                nativeEdit(session, KEY_UP, "", key, 0);
            }
            rebase(target);
            endBatchEdit();
        }

        @Override
        public boolean setComposingRegion(int start, int end) {
            if (!isActive()) {
                return false;
            }
            int low = Math.min(start, end);
            int high = Math.max(start, end);
            beginBatchEdit();
            if (low >= 0 && low < Math.min(high, base)) {
                // Marking committed text, as Gboard does to autocorrect a word,
                // takes it back so what replaces it replaces it natively too.
                uncommit(low);
            }
            super.setComposingRegion(floorBoundary(local(low)), ceilBoundary(local(high)));
            reportPreedit();
            endBatchEdit();
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            return deleteSurrounding(beforeLength, afterLength, false);
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
            return deleteSurrounding(beforeLength, afterLength, true);
        }

        private boolean deleteSurrounding(int beforeLength, int afterLength, boolean codePoints) {
            if (!isActive()) {
                return false;
            }
            int before = Math.max(0, beforeLength);
            int after = Math.max(0, afterLength);
            int a = Math.min(Selection.getSelectionStart(composing),
                    Selection.getSelectionEnd(composing));
            int b = Math.max(Selection.getSelectionStart(composing),
                    Selection.getSelectionEnd(composing));
            int ca = getComposingSpanStart(composing);
            int cb = getComposingSpanEnd(composing);
            if (ca >= 0 && cb >= 0) {
                // BaseInputConnection protects both the selection and composing span.
                a = Math.min(a, Math.min(ca, cb));
                b = Math.max(b, Math.max(ca, cb));
            }
            int length = composing.length();
            int availableBefore = codePoints ? Character.codePointCount(composing, 0, a) : a;
            int availableAfter = codePoints
                    ? Character.codePointCount(composing, b, length) : length - b;
            beginBatchEdit();
            if (codePoints) {
                super.deleteSurroundingTextInCodePoints(before, after);
            } else {
                // Widen a UTF-16 deletion by one unit rather than leave half a surrogate.
                int from = floorBoundary(a - Math.min(before, a));
                int to = ceilBoundary(b + Math.min(after, length - b));
                super.deleteSurroundingText(a - from, to - b);
            }
            if (composing.length() != length) {
                reportPreedit();
            }
            int outsideBefore = takeCommitted(Math.max(0, before - availableBefore), codePoints);
            int outsideAfter = Math.max(0, after - availableAfter);
            if (outsideBefore != 0 || outsideAfter != 0) {
                // The native document is not mirrored: these are counts of native
                // Backspace and Delete presses, not offsets into the field.
                nativeEdit(session, DELETE, "", outsideBefore, outsideAfter);
            }
            endBatchEdit();
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            if (!isActive()) {
                return false;
            }
            int kind;
            if (event.getAction() == KeyEvent.ACTION_DOWN) {
                kind = event.getRepeatCount() == 0 ? KEY_DOWN : KEY_REPEAT;
            } else if (event.getAction() == KeyEvent.ACTION_UP) {
                kind = KEY_UP;
            } else {
                return false;
            }
            int codePoint = event.getUnicodeChar();
            if (Character.isISOControl(codePoint) && event.isCtrlPressed()) {
                codePoint = event.getUnicodeChar(event.getMetaState() & ~KeyEvent.META_CTRL_MASK);
            }
            String text = Character.isValidCodePoint(codePoint) && !Character.isISOControl(codePoint)
                    ? new String(Character.toChars(codePoint)) : "";
            if (kind == KEY_DOWN || kind == KEY_REPEAT) {
                if (event.getKeyCode() == KeyEvent.KEYCODE_DEL) {
                    // The input method drops the character it deleted from its own copy.
                    takeCommitted(1, true);
                } else {
                    // Other keys change the field in ways no mirror follows.
                    committed.setLength(0);
                }
            }
            // Keep IME keys in the same FIFO as commits: dispatching to the NDK
            // input queue would let Enter overtake a preceding clipboard commit.
            // Hardware events still go through NativeActivity's untouched queue.
            nativeEdit(session, kind, text, event.getKeyCode(), event.getMetaState());
            return true;
        }

        @Override
        public boolean performEditorAction(int actionCode) {
            if (!isActive()) {
                return false;
            }
            finishComposingText();
            // BaseInputConnection supplies Enter down/up through our sendKeyEvent.
            return super.performEditorAction(actionCode);
        }

        @Override
        public boolean performContextMenuAction(int id) {
            if (!isActive()) {
                return false;
            }
            int command;
            switch (id) {
                case android.R.id.copy:
                case android.R.id.cut:
                case android.R.id.paste:
                case android.R.id.selectAll:
                    command = id;
                    break;
                case android.R.id.pasteAsPlainText:
                    // Terminals and native fields only take plain text anyway.
                    command = android.R.id.paste;
                    break;
                default:
                    return false;
            }
            finishComposingText();
            committed.setLength(0);
            nativeEdit(session, COMMAND, "", command, 0);
            return true;
        }
    }
}

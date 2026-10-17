package so.stencil.platform;

import android.app.NativeActivity;
import android.content.Context;
import android.graphics.Insets;
import android.graphics.Rect;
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
import android.view.inputmethod.TextAttribute;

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

    private static native void nativeEdit(
            long generation, int kind, String text, int start, int end);

    private static native void nativeInsets(
            boolean keyboardVisible, int backGestureLeft, int backGestureRight);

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
            // Only uncommitted text is mirrored, not a document for extraction/autocorrection.
            info.imeOptions = EditorInfo.IME_ACTION_NONE | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_FULLSCREEN;
            info.initialSelStart = 0;
            info.initialSelEnd = 0;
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
                inputMethodManager().updateSelection(view,
                        Selection.getSelectionStart(composing),
                        Selection.getSelectionEnd(composing),
                        getComposingSpanStart(composing), getComposingSpanEnd(composing));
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
            }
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

        // Android 14's replacement API bypasses BaseInputConnection.commitText.
        @Override
        public boolean replaceText(int start, int end, CharSequence text,
                int newCursorPosition, TextAttribute attributes) {
            if (!isActive()) {
                return false;
            }
            beginBatchEdit();
            boolean replaced = super.replaceText(start, end, text, newCursorPosition, attributes);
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
            if (start < 0 || end < 0 || start > composing.length() || end > composing.length()) {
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

        @Override
        public boolean setComposingRegion(int start, int end) {
            if (!isActive()) {
                return false;
            }
            int low = Math.max(0, Math.min(Math.min(start, end), composing.length()));
            int high = Math.max(0, Math.min(Math.max(start, end), composing.length()));
            beginBatchEdit();
            super.setComposingRegion(floorBoundary(low), ceilBoundary(high));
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
            int outsideBefore = Math.max(0, before - availableBefore);
            int outsideAfter = Math.max(0, after - availableAfter);
            if (outsideBefore != 0 || outsideAfter != 0) {
                // No committed surrounding document is mirrored: these are native
                // delete requests, not offsets into the native text field.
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
            switch (id) {
                case android.R.id.copy:
                case android.R.id.cut:
                case android.R.id.paste:
                case android.R.id.selectAll:
                    finishComposingText();
                    nativeEdit(session, COMMAND, "", id, 0);
                    return true;
                default:
                    return false;
            }
        }
    }
}

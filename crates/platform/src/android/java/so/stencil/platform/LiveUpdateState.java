package so.stencil.platform;

import java.io.IOException;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * What a host's live update says: the text of a content state, the one JSON shape
 * of the states the app shows itself and of those a host pushes.
 *
 * <pre>{"state":"working","working":2,"waiting":0,"since":1794330000,"seq":41,"sealed":"…"}</pre>
 *
 * Only {@code sealed} is read: the text the host sealed with the grant's key, under
 * the id {@code <grant>.activity} and the kind {@code activity} (PushPayload). It
 * says everything shown but the host: the agent's label and message, the approval
 * it asks for, what the host's most urgent agent does, how many agents work and
 * wait, since when (Unix seconds), and the state's number among the grant's. The
 * host shown is the phone's own label for the grant, kept with its key
 * (PushStore), as on pushed notifications: the name the text gives the host is
 * the host's for itself, and is not read.
 *
 * <pre>{"v":1,"host":"devbox","label":"omp · api","message":"Allow edit?",
 * "ask":{"id":"…","expires":1794330600},"state":"waiting","working":1,"waiting":1,
 * "since":1794330000,"seq":1794330042000}</pre>
 *
 * The members beside {@code sealed} repeat the state for a view without the key.
 * Whoever carries the state can change them, so they are not consulted here: a
 * state whose text does not open with the grant's key, or is not version 1 of it,
 * is not that grant's host's. Nothing of it shows and its number counts for
 * nothing.
 *
 * Nothing here needs Android but its org.json: tools/android/test-push.sh runs it
 * on the host JVM with the reference implementation of that package.
 */
final class LiveUpdateState {
    /** The kind the text is sealed as, and of the pushed message that carries a state. */
    static final String KIND = "activity";
    // What follows the grant in the id the text is sealed under, which is also the
    // notification's and the one the grant's seqs are kept under.
    private static final String ID_SUFFIX = ".activity";

    /** Resolves a display label, independent of the sealed state. */
    interface Labels {
        String get(String key, long count);
    }

    /** What the host's most urgent agent does. */
    enum Phase {
        WORKING("working"),
        WAITING("waiting"),
        FINISHED("finished"),
        FAILED("failed");

        private final String titleKey;
        private final String detailKey;

        Phase(String key) {
            titleKey = key + "_title";
            detailKey = key + "_detail";
        }

        /** The phase {@code state} names; one this build does not know reads as working. */
        private static Phase of(String state) {
            switch (state) {
                case "waiting":
                    return WAITING;
                case "finished":
                    return FINISHED;
                case "failed":
                    return FAILED;
                default:
                    return WORKING;
            }
        }
    }

    /** What the host's most urgent agent does. */
    final Phase phase;
    /** The state's number among the grant's: a view never goes back to a lower one. */
    final long seq;
    /** When the phase began, in Unix seconds: where the timer counts from. */
    final long since;
    /** The agent's label; a sentence for the phase when the text names none. */
    final String title;
    /**
     * The agent's message, or the phase in a few words under a label without one;
     * empty when the title already says it all.
     */
    final String text;
    /** The phone's label for the grant's host, from the key store; empty without one. */
    final String host;
    /** The id of the approval that can be answered now; null when there is none. */
    final String ask;

    private LiveUpdateState(Phase phase, long seq, long since, String title, String text,
            String host, String ask) {
        this.phase = phase;
        this.seq = seq;
        this.since = since;
        this.title = title;
        this.text = text;
        this.host = host;
        this.ask = ask;
    }

    /** The id of {@code grant}'s live update. */
    static String id(String grant) {
        return grant + ID_SUFFIX;
    }

    /**
     * Whether {@code id} is the one {@code grant} may push a content state for:
     * its live update's, exactly. So a pushed state reaches no notification of a
     * pane (PushPayload.owns keeps those ids for the other kinds), none the app
     * posted itself and no other grant's.
     */
    static boolean owns(String grant, String id) {
        return id.equals(id(grant));
    }

    /** Whether an agent is under way or waits: the update is live and its timer runs. */
    boolean running() {
        return phase == Phase.WORKING || phase == Phase.WAITING;
    }

    /**
     * What the content state {@code json} says of {@code grant}'s host as of
     * {@code now} (Unix seconds), by its text alone; null when that is not the
     * host's: {@code store} has no key for the grant, the state has no
     * {@code sealed}, it does not open with the key as the grant's update, or it is
     * not version 1 of the text with its state, counts, since and seq.
     *
     * An approval can be answered while the text says its agent waits and until it
     * expires.
     */
    static LiveUpdateState read(PushStore store, String grant, String json, long now, Labels labels) {
        PushStore.Key key = store.key(grant);
        if (key == null) {
            return null;
        }
        try {
            String sealed = string(new JSONObject(json), "sealed");
            String plaintext = PushPayload.open(key.key, grant, id(grant), KIND, sealed);
            return plaintext == null ? null : opened(plaintext, key.host, now, labels);
        } catch (JSONException malformed) {
            return null;
        }
    }

    /**
     * Whether this state is newer than the last one {@code grant}'s live update
     * showed, which it then becomes: the ledger of pushed notifications, under the
     * update's id. Only a state that was read gets here, so only a number the host
     * sealed is ever recorded.
     *
     * @throws IOException when it is newer and that cannot be recorded
     */
    boolean newer(PushStore store, String grant) throws IOException {
        return store.advance(grant, id(grant), seq);
    }

    /**
     * The state the text {@code plaintext} says of the host the phone calls
     * {@code host}.
     *
     * @throws JSONException when it is not version 1 of the text
     */
    private static LiveUpdateState opened(String plaintext, String host, long now, Labels labels)
            throws JSONException {
        JSONObject text = new JSONObject(plaintext);
        if (number(text, "v") != 1) {
            throw new JSONException("the text is not version 1");
        }
        String label = optional(text, "label");
        String message = optional(text, "message");
        Phase phase = Phase.of(string(text, "state"));
        long working = number(text, "working");
        long waiting = number(text, "waiting");
        long since = number(text, "since");
        long seq = number(text, "seq");
        String ask = null;
        if (!text.isNull("ask")) {
            JSONObject asked = text.getJSONObject("ask");
            String id = string(asked, "id");
            if (phase == Phase.WAITING && number(asked, "expires") > now) {
                ask = id;
            }
        }
        if (!label.isEmpty()) {
            return new LiveUpdateState(phase, seq, since, label,
                    message.isEmpty() ? labels.get(phase.detailKey, 0)
                            : message, host, ask);
        }
        String unnamed;
        if (phase == Phase.WAITING && waiting > 1) {
            unnamed = labels.get("waiting_count", waiting);
        } else if (phase == Phase.WORKING && working > 1) {
            unnamed = labels.get("working_count", working);
        } else {
            unnamed = labels.get(phase.titleKey, 0);
        }
        return new LiveUpdateState(phase, seq, since, unnamed, message, host, ask);
    }

    // org.json's own getters convert between strings and numbers, each
    // implementation its own way: a member of another type is malformed instead.

    private static String string(JSONObject object, String name) throws JSONException {
        Object value = object.opt(name);
        if (!(value instanceof String)) {
            throw new JSONException(name + " is not a string");
        }
        return (String) value;
    }

    private static long number(JSONObject object, String name) throws JSONException {
        Object value = object.opt(name);
        if (!(value instanceof Number)) {
            throw new JSONException(name + " is not a number");
        }
        return ((Number) value).longValue();
    }

    /** The string {@code name}; empty when absent or null. */
    private static String optional(JSONObject object, String name) throws JSONException {
        return object.isNull(name) ? "" : string(object, name);
    }
}

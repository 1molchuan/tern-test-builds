// A job queue: the fixture of the semantic highlighting golden. The grammar
// alone can't tell the enum, interface and class where they are used, nor
// which names are fields and method calls; the language server can.

/** Where a job stands. */
enum State {
	Queued,
	Running,
	Done,
}

interface Job {
	id: number;
	name: string;
	state: State;
}

class Queue<T extends Job> {
	private readonly jobs = new Map<number, T>();

	push(job: T): this {
		this.jobs.set(job.id, job);
		return this;
	}

	next(): T | undefined {
		for (const job of this.jobs.values()) {
			if (job.state === State.Queued) {
				job.state = State.Running;
				return job;
			}
		}
		return undefined;
	}
}

const queue = new Queue<Job>();
queue
	.push({ id: 1, name: "fetch", state: State.Queued })
	.push({ id: 2, name: "resize", state: State.Done });
const running: Job | undefined = queue.next();
console.log(running?.name.toUpperCase(), Math.max(running?.id ?? 0, 1));

let mark = $state(0);

export function queueMark(): number {
	return mark;
}

export function queueChanged(): void {
	mark += 1;
}

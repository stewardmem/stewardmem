const KEY = 'stewardmem.chat.unsent';

export function keepUnsent(text: string): void {
	try {
		if (text) sessionStorage.setItem(KEY, text);
		else sessionStorage.removeItem(KEY);
	} catch {
		return;
	}
}

export function unsentText(): string {
	try {
		return sessionStorage.getItem(KEY) ?? '';
	} catch {
		return '';
	}
}

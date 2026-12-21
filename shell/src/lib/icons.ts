/**
 * The app's icons: each pairs an SF Symbol with the Lucide icon drawn where
 * the system has none to give. Import icons from here, never from Lucide.
 */
import type { LucideProps } from '@lucide/svelte';
import type { Component } from 'svelte';
import SystemIcon from '#lib/components/SystemIcon.svelte';

// By path, one file each: the package's index would load every icon it has
// while developing.
import ArrowUp from '@lucide/svelte/icons/arrow-up';
import ArrowLeft from '@lucide/svelte/icons/arrow-left';
import CalendarCheck from '@lucide/svelte/icons/calendar-check';
import Check from '@lucide/svelte/icons/check';
import ClipboardCheck from '@lucide/svelte/icons/clipboard-check';
import Copy from '@lucide/svelte/icons/copy';
import FileText from '@lucide/svelte/icons/file-text';
import LayoutGrid from '@lucide/svelte/icons/layout-grid';
import Link2Off from '@lucide/svelte/icons/link-2-off';
import List from '@lucide/svelte/icons/list';
import ListTree from '@lucide/svelte/icons/list-tree';
import Lock from '@lucide/svelte/icons/lock';
import MessageCircle from '@lucide/svelte/icons/message-circle';
import MessageSquare from '@lucide/svelte/icons/message-square';
import MessagesSquare from '@lucide/svelte/icons/messages-square';
import Mic from '@lucide/svelte/icons/mic';
import AudioLines from '@lucide/svelte/icons/audio-lines';
import Minus from '@lucide/svelte/icons/minus';
import PanelLeft from '@lucide/svelte/icons/panel-left';
import Pencil from '@lucide/svelte/icons/pencil';
import Pin from '@lucide/svelte/icons/pin';
import Plus from '@lucide/svelte/icons/plus';
import Route from '@lucide/svelte/icons/route';
import Search from '@lucide/svelte/icons/search';
import Settings from '@lucide/svelte/icons/settings';
import ShieldCheck from '@lucide/svelte/icons/shield-check';
import Split from '@lucide/svelte/icons/split';
import Square from '@lucide/svelte/icons/square';
import SquarePen from '@lucide/svelte/icons/square-pen';
import SquareTerminal from '@lucide/svelte/icons/square-terminal';
import Trash2 from '@lucide/svelte/icons/trash-2';
import Volume2 from '@lucide/svelte/icons/volume-2';
import X from '@lucide/svelte/icons/x';

/** Every symbol the app asks the core for, collected as the icons are made. */
export const SYMBOL_NAMES: string[] = [];

function icon(symbol: string, fallback: Component<LucideProps>): Component<LucideProps> {
	if (!SYMBOL_NAMES.includes(symbol)) SYMBOL_NAMES.push(symbol);
	return (anchor, props) => SystemIcon(anchor, { symbol, fallback, props });
}

// The sidebar
/** New chat: the compose mark Mail, Messages and Notes use. */
export const ComposeIcon = icon('square.and.pencil', SquarePen);
/** The system has one plain chat bubble, so both of Lucide's map to it. */
export const MessageCircleIcon = icon('bubble.left', MessageCircle);
export const MessageSquareIcon = icon('bubble.left', MessageSquare);
export const PanelLeftIcon = icon('sidebar.left', PanelLeft);
export const SettingsIcon = icon('gearshape', Settings);

// Surfaces
export const CalendarCheckIcon = icon('calendar', CalendarCheck);
export const ClipboardCheckIcon = icon('checklist', ClipboardCheck);
export const FileTextIcon = icon('text.document', FileText);
export const LayoutGridIcon = icon('square.grid.2x2', LayoutGrid);
export const ListIcon = icon('list.bullet', List);
export const ListTreeIcon = icon('list.bullet.indent', ListTree);
export const RouteIcon = icon('point.topleft.down.to.point.bottomright.curvepath', Route);
export const ShieldCheckIcon = icon('checkmark.shield', ShieldCheck);

// The composer
export const ArrowUpIcon = icon('arrow.up', ArrowUp);
export const ArrowLeftIcon = icon('arrow.left', ArrowLeft);
/** Stop, for a running answer and for reading aloud. */
export const SquareIcon = icon('stop.fill', Square);
/** The symbol AppKit puts on its own Start Dictation menu item. */
export const MicrophoneIcon = icon('microphone', Mic);
/** Talk: a spoken conversation with the chat. */
export const TalkIcon = icon('waveform', AudioLines);
export const TerminalIcon = icon('apple.terminal', SquareTerminal);
export const LockIcon = icon('lock', Lock);

// The row under an answer
/** The symbol AppKit puts on its own Copy menu item. */
export const CopyIcon = icon('document.on.document', Copy);
export const CheckIcon = icon('checkmark', Check);
export const BranchIcon = icon('arrow.trianglehead.branch', Split);
export const PinIcon = icon('pin', Pin);
/** Filled means on, as in Notes and Messages. */
export const PinnedIcon = icon('pin.fill', Pin);
export const SpeakerIcon = icon('speaker.wave.2', Volume2);
/** Two bubbles: a side chat about this answer. */
export const SideChatIcon = icon('bubble.left.and.bubble.right', MessagesSquare);

// Everywhere
export const Link2OffIcon = icon('personalhotspot.slash', Link2Off);
export const PencilIcon = icon('pencil', Pencil);
export const PlusIcon = icon('plus', Plus);
export const MinusIcon = icon('minus', Minus);
export const SearchIcon = icon('magnifyingglass', Search);
export const Trash2Icon = icon('trash', Trash2);
export const XIcon = icon('xmark', X);

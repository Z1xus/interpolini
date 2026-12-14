<script lang="ts">
	import { moment } from "#lib/assets.ts";
	import FrameStrip from "#lib/components/FrameStrip.svelte";
	import Segment from "#lib/components/Segment.svelte";
	import Slider from "#lib/components/Slider.svelte";
	import { usePane } from "#lib/pane.svelte.ts";
	import type { Control } from "#lib/show.ts";
	import { required } from "#lib/required.ts";
	import type { Attachment } from "svelte/attachments";

	let {
		control,
		selected = $bindable(),
		onchange
	}: { control: Control; selected: number | string; onchange: () => void } = $props();
	const pane = usePane();
	const labels = $derived(control.kind === "choose" ? control.options.map((o) => o.label) : []);

	let root: Element | null = null;
	let observer: IntersectionObserver | undefined;
	const pending = new WeakMap<Element, () => void>();

	const observe = (canvas: HTMLCanvasElement, paint: () => void) => {
		const host = canvas.closest("[role=group]");
		if (!observer || root !== host) {
			observer?.disconnect();
			root = host;
			observer = new IntersectionObserver(
				(entries) => {
					for (const item of entries) {
						if (!item.isIntersecting) continue;
						observer?.unobserve(item.target);
						const run = pending.get(item.target);
						pending.delete(item.target);
						run?.();
					}
				},
				{ root: host, rootMargin: "200px" }
			);
		}
		pending.set(canvas, paint);
		observer.observe(canvas);
		return () => {
			pending.delete(canvas);
			observer?.unobserve(canvas);
		};
	};

	$effect(() => () => {
		observer?.disconnect();
	});

	const thumbnail =
		(frame: number): Attachment<HTMLCanvasElement> =>
		(canvas) => {
			const entry = pane.store.get("moment");
			if (entry?.status !== "ready" || !(entry.resource instanceof ImageBitmap)) return;
			const bitmap = entry.resource;
			return observe(canvas, () => {
				const [width, height] = [moment.width, moment.height];
				const column = frame % moment.columns;
				const row = Math.floor(frame / moment.columns);
				required(canvas.getContext("2d")).drawImage(
					bitmap,
					column * width,
					row * height,
					width,
					height,
					0,
					0,
					canvas.width,
					canvas.height
				);
			});
		};

	const pick = (frame: number) => {
		selected = frame;
		onchange();
		pane.playback.stop();
		pane.playback.frame = frame;
	};

	let curve = $state("");

	$effect(() => {
		if (control.kind === "curve" && !control.options.includes(selected as string)) {
			curve = selected as string;
		}
	});
</script>

{#snippet tile(frame: number)}
	<canvas width="192" height="108" {@attach thumbnail(frame)} class="size-full"></canvas>
{/snippet}

{#if control.kind === "range"}
	<Slider
		label={control.label}
		min={control.min}
		max={control.max}
		step={control.step}
		{onchange}
		bind:value={() => selected as number, (value) => (selected = value)}
	/>
{:else if control.kind === "choose"}
	<Segment
		label={control.label}
		options={labels}
		{onchange}
		bind:value={() => labels[selected as number], (label) => (selected = labels.indexOf(label))}
	/>
{:else if control.kind === "curve"}
	{@const picked = control.options.includes(selected as string) ? (selected as string) : "custom"}
	<div class="grid gap-3">
		<Segment
			label={control.label}
			options={[...control.options]}
			{onchange}
			bind:value={
				() => picked, (label) => (selected = label === "custom" ? curve || control.custom : label)
			}
		/>
		{#if picked === "custom"}
			<label class="grid grid-cols-[auto_minmax(0,1fr)] items-center gap-3 text-sm text-muted">
				Custom weights
				<input
					type="text"
					value={selected as string}
					spellcheck="false"
					autocomplete="off"
					oninput={(event) => {
						curve = event.currentTarget.value;
						selected = curve;
						onchange();
					}}
					class="rounded-sm border border-seam bg-transparent px-2 py-1 font-mono text-ink focus:border-accent focus:outline-2 focus:outline-accent"
				/>
			</label>
		{/if}
	</div>
{:else}
	<FrameStrip
		label={control.label}
		from={control.from}
		to={control.to}
		value={pane.playback.frame}
		real={(frame) => frame % moment.real === 0}
		{tile}
		onselect={pick}
	/>
{/if}

<script lang="ts">
  import SharedTagPicker, { type TagPickerOption } from '../../pickers/TagPicker.svelte';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    availableTags: string[];
    selectedTags: string[];
    onToggleTag: (name: string) => void;
    onCreateTag: (name: string) => void;
    onClose: () => void;
  }

  let { open, anchor, forceMode, availableTags, selectedTags, onToggleTag, onCreateTag, onClose }: Props =
    $props();

  const tags = $derived.by(() => {
    const selected = new Set(selectedTags.map((name) => name.toLowerCase()));
    const options: TagPickerOption[] = [];
    for (const name of [...availableTags, ...selectedTags]) {
      const key = name.toLowerCase();
      if (!options.some((tag) => tag.name.toLowerCase() === key)) {
        options.push({ id: name, name, selected: selected.has(key) });
      }
    }
    return options;
  });
</script>

<SharedTagPicker
  variant="quick-entry"
  {open}
  {anchor}
  {forceMode}
  {tags}
  {onToggleTag}
  {onCreateTag}
  {onClose}
/>

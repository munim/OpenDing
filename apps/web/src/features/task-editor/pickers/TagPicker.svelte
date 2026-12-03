<script lang="ts">
  import SharedTagPicker from '../../pickers/TagPicker.svelte';
  import type { TagEntity } from '../../views/model';
  import { buildTagTree, cleanTagName, flattenTagTree } from '../model';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    allTags: readonly TagEntity[];
    directTagIds: readonly string[];
    inheritedTagIds?: readonly string[];
    onToggleTag: (tagId: string) => void | Promise<void>;
    onCreateTag: (name: string) => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    allTags,
    directTagIds,
    inheritedTagIds = [],
    onToggleTag,
    onCreateTag,
    onClose,
  }: Props = $props();

  const hierarchy = $derived(flattenTagTree(buildTagTree(allTags)));
  const matchOrder = $derived(new Map(allTags.map((tag, index) => [tag.id, index])));
  const tags = $derived(
    hierarchy.map(({ tag, depth }) => {
      const selected = directTagIds.includes(tag.id);
      return {
        id: tag.id,
        name: cleanTagName(tag.name),
        selected,
        inherited: !selected && inheritedTagIds.includes(tag.id),
        depth,
        shortcutSlot: tag.shortcut_slot,
        matchOrder: matchOrder.get(tag.id),
      };
    }),
  );
</script>

<SharedTagPicker variant="task-editor" bind:open {anchor} {tags} {onToggleTag} {onCreateTag} {onClose} />

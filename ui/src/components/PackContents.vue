<script setup lang="ts">
/**
 * What a pack describes, drawn as readable sections.
 *
 * The same block is used for a pack this build ships and for one that is installed, because a person
 * deciding whether to approve a pack needs to read the same content either way. It is content only:
 * nothing here can run, switch on, or grant anything.
 */
import { VChip } from 'vuetify/components'
import type { PackContent } from '../api/packs'

defineProps<{ content: PackContent }>()
</script>

<template>
  <div
    class="mt-4"
    data-test="packs-content"
  >
    <section
      v-if="content.roles.length > 0"
      class="mt-3"
    >
      <h4 class="text-subtitle-2">
        Roles
      </h4>
      <ul class="text-body-2">
        <li
          v-for="role in content.roles"
          :key="role.id"
          data-test="packs-role"
        >
          <strong>{{ role.title }}</strong>
          <code>{{ role.id }}</code>
          <template v-if="role.instructions !== ''">
            — {{ role.instructions }}
          </template>
        </li>
      </ul>
    </section>

    <section
      v-if="content.aliases.length > 0"
      class="mt-3"
    >
      <h4 class="text-subtitle-2">
        Aliases
      </h4>
      <p
        class="text-body-2"
        data-test="packs-aliases"
      >
        <VChip
          v-for="alias in content.aliases"
          :key="alias.alias"
          size="small"
          class="me-2"
        >
          {{ alias.alias }} → {{ alias.role }}
        </VChip>
      </p>
    </section>

    <section
      v-if="content.task_types.length > 0"
      class="mt-3"
    >
      <h4 class="text-subtitle-2">
        Task types and their evidence
      </h4>
      <div
        v-for="task in content.task_types"
        :key="task.id"
        class="mt-2"
        data-test="packs-task-type"
      >
        <p class="text-body-2 mb-1">
          <strong>{{ task.title }}</strong>
          <code>{{ task.id }}</code>
        </p>
        <ul class="text-body-2">
          <li
            v-for="line in task.evidence"
            :key="line"
            data-test="packs-evidence"
          >
            {{ line }}
          </li>
        </ul>
      </div>
    </section>

    <section
      v-if="content.workspace_files.length > 0"
      class="mt-3"
    >
      <h4 class="text-subtitle-2">
        Workspace files
      </h4>
      <p
        class="text-body-2"
        data-test="packs-workspace-files"
      >
        <code
          v-for="file in content.workspace_files"
          :key="file.path"
          class="me-3"
        >{{ file.path }}</code>
      </p>
    </section>

    <section
      v-if="content.prompts.length > 0 || content.checklists.length > 0"
      class="mt-3"
    >
      <h4 class="text-subtitle-2">
        Prompts and checklists
      </h4>
      <p
        class="text-body-2"
        data-test="packs-prompts"
      >
        <span
          v-for="prompt in content.prompts"
          :key="prompt.id"
          class="me-3"
        ><code>{{ prompt.id }}</code></span>
      </p>
      <p
        class="text-body-2"
        data-test="packs-checklists"
      >
        <span
          v-for="checklist in content.checklists"
          :key="checklist.id"
          class="me-3"
        ><code>{{ checklist.id }}</code>
          ({{ checklist.items.length }} {{ checklist.items.length === 1 ? 'item' : 'items' }})</span>
      </p>
    </section>

    <section
      v-if="content.connector_presets.length > 0"
      class="mt-3"
    >
      <h4 class="text-subtitle-2">
        Connector presets
      </h4>
      <ul class="text-body-2">
        <li
          v-for="connector in content.connector_presets"
          :key="connector.name"
          data-test="packs-connector"
        >
          <strong>{{ connector.name }}</strong> — <code>{{ connector.host }}</code>
          <VChip
            size="small"
            class="ms-2"
            data-test="packs-connector-state"
          >
            {{ connector.enabled ? 'on' : 'off' }}
          </VChip>
        </li>
      </ul>
    </section>

    <section
      v-if="content.sandbox_profile != null"
      class="mt-3"
    >
      <h4 class="text-subtitle-2">
        Sandbox profile
      </h4>
      <p
        class="text-body-2"
        data-test="packs-sandbox"
      >
        <code>{{ content.sandbox_profile.name }}</code>, network
        <strong>{{ content.sandbox_profile.network }}</strong>
      </p>
    </section>

    <section
      v-if="content.example_routines.length > 0"
      class="mt-3"
    >
      <h4 class="text-subtitle-2">
        Example routines
      </h4>
      <ul class="text-body-2">
        <li
          v-for="routine in content.example_routines"
          :key="routine.name"
          data-test="packs-routine"
        >
          <strong>{{ routine.name }}</strong> — {{ routine.instructions }}
          <VChip
            size="small"
            class="ms-2"
            data-test="packs-routine-state"
          >
            {{ routine.enabled ? 'on' : 'off' }}
          </VChip>
        </li>
      </ul>
    </section>
  </div>
</template>

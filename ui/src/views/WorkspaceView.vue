<script setup lang="ts">
/**
 * The shared workspace page.
 *
 * It reads one loopback route and shows what it gets: the squad's files with the
 * version, author, size, and time of each; the selected file's text; the diff the
 * version recorded against the one before it; and the whole history, newest
 * first. A person can step back through any version the hub still holds.
 *
 * The page is read only, and that is deliberate. A version names the bot that
 * wrote it, and a window has no bot to name, so a bot writes with its workspace
 * tools and this page only reads. It never shows an API key, a credential, or a
 * secret: the route does not return one, and nothing here asks for one.
 */
import { computed, onMounted, ref } from 'vue'
import {
  VAlert,
  VBtn,
  VCard,
  VCardText,
  VCardTitle,
  VContainer,
  VProgressCircular,
  VTable,
} from 'vuetify/components'
import { createHttpWorkspaceClient, WorkspaceRefused } from '../api/workspace'
import type {
  Workspace,
  WorkspaceClient,
  WorkspaceFile,
  WorkspaceQuery,
  WorkspaceVersion,
} from '../api/workspace'
import { apiConfig } from '../api/config'

const props = defineProps<{ client?: WorkspaceClient }>()

const config = apiConfig()
const fallback = createHttpWorkspaceClient({ baseUrl: config.baseUrl })
const client = computed<WorkspaceClient>(() => props.client ?? fallback)

const workspace = ref<Workspace | null>(null)
const busy = ref<boolean>(false)
const error = ref<string>('')
const loaded = ref<boolean>(false)

/** The version the page is showing, with the author and time the history holds. */
const shown = computed<WorkspaceVersion | null>(() => {
  const space = workspace.value
  if (space == null) {
    return null
  }
  return space.versions.find((version) => version.version === space.version) ?? null
})

/** The squad id to keep when a file or a version is selected. */
function squadId(): string | undefined {
  return workspace.value?.squad?.id
}

/** Reads the workspace, or one file of it. */
async function load(query: WorkspaceQuery = {}): Promise<void> {
  busy.value = true
  error.value = ''
  try {
    workspace.value = await client.value.read(query)
    loaded.value = true
  } catch (error_) {
    if (error_ instanceof WorkspaceRefused) {
      error.value = error_.message
    } else if (error_ instanceof Error) {
      error.value = error_.message
    } else {
      error.value = 'The shared workspace read failed.'
    }
  } finally {
    busy.value = false
  }
}

/** Draws one file in the list. */
async function select(file: WorkspaceFile): Promise<void> {
  await load({ squad: squadId(), path: file.path })
}

/** Draws one past version of the file already selected. */
async function showVersion(version: number): Promise<void> {
  const space = workspace.value
  if (space == null) {
    return
  }
  await load({ squad: squadId(), path: space.path, version })
}

/** The author of a file, or a dash for the template nobody wrote. */
function authorText(author: string): string {
  return author === '' ? '—' : author
}

onMounted(() => load())
</script>

<template>
  <VContainer data-test="workspace-view">
    <VCard>
      <VCardTitle>
        Shared workspace
        <span
          v-if="workspace?.squad != null"
          class="text-body-2 text-medium-emphasis"
        >
          · {{ workspace.squad.name }}
        </span>
      </VCardTitle>
      <VCardText>
        <VAlert
          v-if="error !== ''"
          type="error"
          variant="tonal"
          data-test="workspace-error"
        >
          {{ error }}
        </VAlert>

        <VProgressCircular
          v-if="busy"
          indeterminate
          class="mt-3"
          data-test="workspace-busy"
        />

        <VAlert
          v-if="workspace?.hidden === true"
          type="warning"
          variant="tonal"
          class="mt-3"
          data-test="workspace-hidden"
        >
          {{ workspace.message }}
        </VAlert>

        <p
          v-else-if="loaded && workspace != null && workspace.files.length === 0"
          class="mt-3 text-body-2"
          data-test="workspace-empty"
        >
          {{ workspace.message !== ''
            ? workspace.message
            : 'The squad has no files in its shared workspace yet.' }}
        </p>

        <VAlert
          v-else-if="workspace != null && workspace.message !== ''"
          type="info"
          variant="tonal"
          class="mt-3"
          data-test="workspace-message"
        >
          {{ workspace.message }}
        </VAlert>

        <VTable
          v-if="workspace != null && workspace.files.length > 0"
          density="compact"
          class="mt-4"
          data-test="workspace-files"
        >
          <thead>
            <tr>
              <th scope="col">File</th>
              <th scope="col">Version</th>
              <th scope="col">Author</th>
              <th scope="col">Size</th>
              <th scope="col">Written</th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="file in workspace.files"
              :key="file.path"
              class="cursor-pointer"
              data-test="workspace-file"
              @click="select(file)"
            >
              <td>{{ file.path }}</td>
              <td>{{ file.version }}</td>
              <td>{{ authorText(file.author) }}</td>
              <td>{{ file.chars }} chars</td>
              <td>{{ file.when }}</td>
            </tr>
          </tbody>
        </VTable>

        <section
          v-if="workspace != null && !workspace.hidden && workspace.version > 0"
          class="mt-8"
          data-test="workspace-selected"
        >
          <h2 class="text-h6">
            {{ workspace.path }}
            <span class="text-body-2 text-medium-emphasis">
              version {{ workspace.version }}
            </span>
          </h2>
          <p
            v-if="shown != null"
            class="text-body-2 text-medium-emphasis"
          >
            {{ authorText(shown.author) }} · {{ shown.when }} ·
            <code>{{ shown.hash }}</code>
          </p>

          <h3 class="text-subtitle-1 mt-4">
            Text
          </h3>
          <pre
            class="text-body-2"
            data-test="workspace-content"
          >{{ workspace.content }}</pre>

          <h3 class="text-subtitle-1 mt-4">
            Diff
          </h3>
          <pre
            class="text-body-2"
            data-test="workspace-diff"
          >{{ workspace.diff }}</pre>
          <p
            v-if="workspace.diff === ''"
            class="text-body-2 text-medium-emphasis"
            data-test="workspace-first-version"
          >
            This is the file's first version, so there is no earlier text to diff.
          </p>

          <h3 class="text-subtitle-1 mt-4">
            History
          </h3>
          <VTable
            density="compact"
            data-test="workspace-history"
          >
            <thead>
              <tr>
                <th scope="col">Version</th>
                <th scope="col">Author</th>
                <th scope="col">Written</th>
                <th scope="col" />
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="version in workspace.versions"
                :key="version.version"
                data-test="workspace-version"
              >
                <td>{{ version.version }}</td>
                <td>{{ authorText(version.author) }}</td>
                <td>{{ version.when }}</td>
                <td>
                  <VBtn
                    v-if="version.version !== workspace.version"
                    size="small"
                    variant="text"
                    data-test="workspace-show-version"
                    @click="showVersion(version.version)"
                  >
                    Show
                  </VBtn>
                </td>
              </tr>
            </tbody>
          </VTable>
        </section>

        <p class="text-caption mt-6">
          This page is read only. A bot writes a version with its workspace tools,
          and every version records the bot, the time, and a real diff.
        </p>
      </VCardText>
    </VCard>
  </VContainer>
</template>

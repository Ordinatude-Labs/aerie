<script setup lang="ts">
import {
  VAlert,
  VApp,
  VAppBar,
  VAppBarTitle,
  VBtn,
  VMain,
} from 'vuetify/components'
import { RouterView } from 'vue-router'
import CaptureBanner from './components/CaptureBanner.vue'

/** Where the desktop app, the primary client, is explained. */
const desktopGuide =
  'https://github.com/Ordinatude-Labs/aerie/blob/main/docs/operations/desktop-app.md'
</script>

<template>
  <VApp>
    <VAppBar density="compact">
      <VAppBarTitle>Aerie</VAppBarTitle>
      <div class="ms-auto d-flex ga-2">
        <VBtn
          to="/"
          variant="text"
        >
          Status
        </VBtn>
        <VBtn
          to="/chat"
          variant="text"
        >
          Chat
        </VBtn>
        <VBtn
          to="/security"
          variant="text"
        >
          Security
        </VBtn>
        <VBtn
          to="/teams"
          variant="text"
        >
          Teams
        </VBtn>
        <VBtn
          to="/squad"
          variant="text"
        >
          Squad
        </VBtn>
        <VBtn
          to="/workspace"
          variant="text"
        >
          Workspace
        </VBtn>
        <VBtn
          to="/lab"
          variant="text"
        >
          Lab
        </VBtn>
        <VBtn
          to="/secrets"
          variant="text"
        >
          Secrets
        </VBtn>
        <VBtn
          to="/integrations"
          variant="text"
        >
          Integrations
        </VBtn>
        <VBtn
          to="/packs"
          variant="text"
        >
          Packs
        </VBtn>
      </div>
    </VAppBar>
    <VMain>
      <VAlert
        class="web-preview-banner"
        color="info"
        density="compact"
        icon="mdi-monitor-eye"
        variant="tonal"
        data-test="web-preview-banner"
      >
        <strong>Web preview</strong> — the native desktop app is the primary client.
        This preview shows what the hub exposes but is not a complete client:
        installation setup, provider settings, usage limits, bot budgets, and safety
        holds are managed from the desktop app or CLI.
        <a
          :href="desktopGuide"
          target="_blank"
          rel="noopener"
          data-test="web-preview-desktop-link"
        >About the desktop app</a>
      </VAlert>
      <CaptureBanner />
      <RouterView />
    </VMain>
  </VApp>
</template>

<script setup lang="ts">
import {
  VApp,
  VAppBar,
  VAppBarTitle,
  VBtn,
  VMain,
} from 'vuetify/components'
import { RouterView } from 'vue-router'
import CaptureBanner from './components/CaptureBanner.vue'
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
          to="/secrets"
          variant="text"
        >
          Secrets
        </VBtn>
      </div>
    </VAppBar>
    <VMain>
      <CaptureBanner />
      <RouterView />
    </VMain>
  </VApp>
</template>

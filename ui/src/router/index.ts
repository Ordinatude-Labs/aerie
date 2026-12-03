import { createRouter, createWebHistory } from 'vue-router'
import type { RouteRecordRaw } from 'vue-router'
import ChatView from '../views/ChatView.vue'
import DesktopView from '../views/DesktopView.vue'
import HomeView from '../views/HomeView.vue'
import IntegrationsView from '../views/IntegrationsView.vue'
import LabView from '../views/LabView.vue'
import PacksView from '../views/PacksView.vue'
import SecretsView from '../views/SecretsView.vue'
import SecurityView from '../views/SecurityView.vue'
import SetupView from '../views/SetupView.vue'
import SquadView from '../views/SquadView.vue'
import TeamsView from '../views/TeamsView.vue'
import WorkspaceView from '../views/WorkspaceView.vue'

/** The routes that the Aerie interface shows. */
export const routes: RouteRecordRaw[] = [
  { path: '/', name: 'home', component: HomeView },
  { path: '/chat', name: 'chat', component: ChatView },
  { path: '/security', name: 'security', component: SecurityView },
  { path: '/teams', name: 'teams', component: TeamsView },
  { path: '/squad', name: 'squad', component: SquadView },
  { path: '/workspace', name: 'workspace', component: WorkspaceView },
  { path: '/lab', name: 'lab', component: LabView },
  { path: '/secrets', name: 'secrets', component: SecretsView },
  { path: '/integrations', name: 'integrations', component: IntegrationsView },
  { path: '/packs', name: 'packs', component: PacksView },
  { path: '/desktop/:session', name: 'desktop', component: DesktopView },
  // The first run is not a page in the bar: a hub is set up once, and a link to it afterwards
  // would only show a page that says so.
  { path: '/setup', name: 'setup', component: SetupView, meta: { firstRun: true } },
]

export const router = createRouter({
  history: createWebHistory(import.meta.env.BASE_URL),
  routes,
})

export default router

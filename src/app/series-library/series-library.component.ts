import { Component, Input, OnDestroy, ViewChild } from '@angular/core';
import { CdkVirtualScrollViewport } from '@angular/cdk/scrolling';
import { invoke } from '@tauri-apps/api/core';
import { Channel } from '../models/channel';
import { Filters } from '../models/filters';
import { ViewMode } from '../models/viewMode';
import { PagedList } from './paged-list';
export interface SeriesCard { id: number; source_id: number; name: string; image?: string; native: boolean; favorite?: boolean; channel?: Channel; }
export interface SeriesSeason { id: number; number: number; }
@Component({ selector:'app-series-library', templateUrl:'./series-library.component.html', styleUrl:'./series-library.component.css' })
export class SeriesLibraryComponent implements OnDestroy {
  readonly viewMode = ViewMode.All;
  favoritesOnly = false;
  cards = new PagedList<SeriesCard>(card => `${card.source_id}:${card.native}:${card.id}`, () => { this.buildRows(); this.scheduleFill(); });
  seasons = new PagedList<SeriesSeason>(season => season.id, () => this.scheduleFill());
  episodes = new PagedList<Channel>(channel => channel.id!, () => this.scheduleFill());
  rows: SeriesCard[][] = [];
  columns = 6;
  rowHeight = 370;
  selected?: SeriesCard;
  season?: SeriesSeason;
  preparing = false;
  detailError = '';
  favoriteError = '';
  private favoritePending = new Set<string>();
  brokenArtwork = new Set<string>();
  private detailRequest = 0;
  private destroyed = false;
  private resize?: ResizeObserver;
  private cardViewport?: CdkVirtualScrollViewport;
  private currentFilters?: Filters;
  @ViewChild('seasonViewport') seasonViewport?: CdkVirtualScrollViewport;
  @ViewChild('episodeViewport') episodeViewport?: CdkVirtualScrollViewport;
  @ViewChild('cardViewport') set viewport(view: CdkVirtualScrollViewport | undefined) {
    this.resize?.disconnect(); this.cardViewport = view;
    if (view) {
      this.resize = new ResizeObserver(entries => {
        const width = entries[0].contentRect.width;
        this.columns = Math.max(1, Math.floor(width / Math.min(420, Math.max(180, window.innerWidth * .11))));
        this.rowHeight = Math.round((width - (this.columns - 1) * 16 - 8) / this.columns * 1.5 + 78);
        this.buildRows(); view.checkViewportSize(); this.scheduleFill();
      });
      this.resize.observe(view.elementRef.nativeElement);
    }
  }
  @Input() set filters(filters: Filters | undefined) {
    if (!filters) return;
    this.currentFilters = { ...filters, source_ids:[...filters.source_ids] };
    this.favoritesOnly = filters.view_type === ViewMode.Favorites;
    this.close();
    this.brokenArtwork.clear();
    const snapshot = this.currentFilters;
    void this.cards.reset(page => this.queryCards({ ...snapshot, page }));
  }
  saveFavorite(card:SeriesCard, favorite:boolean):Promise<unknown> { return invoke('set_series_favorite', {card,favorite}); }
  async toggleFavorite(card:SeriesCard) {
    const key=this.cardKey(card);
    if (this.favoritePending.has(key)) return;
    this.favoritePending.add(key); this.favoriteError='';
    try {
      await this.saveFavorite(card,!card.favorite);
      if (!this.destroyed) { card.favorite=!card.favorite; if (card.channel) card.channel.favorite=card.favorite; }
    } catch { if (!this.destroyed) this.favoriteError='Serienfavorit konnte nicht gespeichert werden.'; }
    finally { this.favoritePending.delete(key); }
  }
  queryCards(filters: Filters): Promise<SeriesCard[]> { return invoke('search_series_library', { filters }); }
  querySeasons(card: SeriesCard, page: number): Promise<SeriesSeason[]> { return invoke('series_seasons', { card, page }); }
  queryEpisodes(card: SeriesCard, season: number, page: number): Promise<Channel[]> { return invoke('series_episodes', { card, season, page }); }
  prepare(card: SeriesCard): Promise<unknown> { return card.native ? Promise.resolve() : invoke('get_episodes', { channel:card.channel }); }
  buildRows() {
    this.rows = [];
    for (let i=0; i<this.cards.items.length; i+=this.columns) this.rows.push(this.cards.items.slice(i,i+this.columns));
  }
  scheduleFill() {
    setTimeout(() => {
      if (this.destroyed) return;
      if (!this.selected) this.cardScrolled(this.cardViewport?.getRenderedRange().start || 0);
      else { this.seasonScrolled(this.seasonViewport?.getRenderedRange().start || 0); this.episodeScrolled(this.episodeViewport?.getRenderedRange().start || 0); }
    });
  }
  cardScrolled(index: number) {
    if (this.destroyed || this.selected || this.cards.error) return;
    if (index + Math.ceil((this.cardViewport?.getViewportSize() || 700) / this.rowHeight) + 2 >= this.rows.length) void this.cards.load();
  }
  seasonScrolled(index: number) {
    if (this.destroyed || this.seasons.error) return;
    if (index + Math.ceil((this.seasonViewport?.getViewportSize() || 400) / 44) + 4 >= this.seasons.items.length) void this.seasons.load();
  }
  episodeScrolled(index: number) {
    if (this.destroyed || this.episodes.error) return;
    if (index + Math.ceil((this.episodeViewport?.getViewportSize() || 700) / 96) + 4 >= this.episodes.items.length) void this.episodes.load();
  }
  async open(card: SeriesCard) {
    this.close(); this.selected = card; this.preparing = true;
    const request = this.detailRequest;
    try {
      await this.prepare(card);
      if (request !== this.detailRequest || this.destroyed) return;
      await this.seasons.reset(page => this.querySeasons(card, page));
      if (request !== this.detailRequest || this.destroyed) return;
      if (this.seasons.items.length) await this.selectSeason(this.seasons.items[0]);
    } catch { if (request === this.detailRequest) this.detailError = 'Serie konnte nicht geladen werden. Bitte erneut versuchen.'; }
    finally { if (request === this.detailRequest) this.preparing = false; }
  }
  async selectSeason(season: SeriesSeason) {
    if (!this.selected) return;
    this.season = season;
    this.episodeViewport?.scrollToIndex(0);
    const card = this.selected;
    await this.episodes.reset(page => this.queryEpisodes(card, season.id, page));
  }
  close() {
    this.detailRequest++;
    this.selected = undefined; this.season = undefined; this.preparing = false; this.detailError = '';
    this.seasons.invalidate(); this.episodes.invalidate();
  }
  invalidate() { this.close(); this.cards.invalidate(); }
  refresh() { if (this.currentFilters) this.filters = this.currentFilters; }
  cardKey(card: SeriesCard) { return `${card.source_id}:${card.native}:${card.id}`; }
  trackCard = (_: number, card: SeriesCard) => this.cardKey(card);
  trackSeason = (_: number, season: SeriesSeason) => season.id;
  trackEpisode = (_: number, channel: Channel) => channel.id;
  focusFirst() {
    const viewport = this.selected ? this.episodeViewport : this.cardViewport;
    viewport?.scrollToIndex(0);
    setTimeout(() => {
      if (!this.destroyed) document.getElementById(this.selected ? 'tile-0' : 'series-card-0')?.focus();
    }, 50);
  }
  async navigate(key: string) {
    const viewport = this.selected ? this.episodeViewport : this.cardViewport;
    const list = this.selected ? this.episodes : this.cards;
    const columns = this.selected ? 1 : this.columns;
    const active = document.activeElement as HTMLElement | null;
    const index = Number(active?.closest('[data-series-index]')?.getAttribute('data-series-index') || 0);
    const increment = key === 'ArrowUp' ? -columns : key === 'ArrowDown' ? columns : key === 'ArrowLeft' || key === 'ShiftTab' ? -1 : 1;
    let next = Math.max(0, index + increment);
    if (next >= list.items.length && !list.end) await list.load();
    next = Math.min(next, Math.max(0, list.items.length - 1));
    viewport?.scrollToIndex(this.selected ? next : Math.floor(next / columns));
    setTimeout(() => {
      if (this.destroyed) return;
      document.getElementById(this.selected ? `tile-${next}` : `series-card-${next}`)?.focus();
    }, 50);
  }
  ngOnDestroy() { this.destroyed = true; this.resize?.disconnect(); this.invalidate(); }
}

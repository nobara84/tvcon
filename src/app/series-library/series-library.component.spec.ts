import { SeriesLibraryComponent, SeriesCard } from './series-library.component';
import { Filters } from '../models/filters';
import { MediaType } from '../models/mediaType';
import { ViewMode } from '../models/viewMode';
describe('native series navigation', () => {
  let library:SeriesLibraryComponent;
  const card:SeriesCard={id:1,source_id:7,name:'Andor',native:true};
  beforeEach(()=>library=new SeriesLibraryComponent());
  afterEach(()=>library.ngOnDestroy());
  it('opens native seasons and plays through existing channel data without Xtream fetching', async () => {
    spyOn(library,'querySeasons').and.resolveTo([{id:20,number:1},{id:21,number:2}]);
    spyOn(library,'queryEpisodes').and.resolveTo([{id:10,media_type:MediaType.serie,episode_num:5,url:'https://example.invalid/5.mp4'}]);
    await library.open(card);
    expect(library.selected).toEqual(card); expect(library.season?.number).toBe(1);
    expect(library.queryEpisodes).toHaveBeenCalledWith(card,20,1);
    expect(library.episodes.items[0].episode_num).toBe(5);
    await library.selectSeason({id:21,number:2});
    expect(library.queryEpisodes).toHaveBeenCalledWith(card,21,1);
  });
  it('resets library and details when category or search changes', async () => {
    spyOn(library,'queryCards').and.resolveTo([card]);
    const filters:Filters={source_ids:[7],media_types:[MediaType.serie],view_type:ViewMode.All,page:1,use_keywords:false};
    library.filters=filters; await Promise.resolve();
    library.selected=card;
    library.filters={...filters,group_id:8,query:'Rider'};
    expect(library.selected).toBeUndefined();
    expect(library.cards.items).toEqual([]);
    await Promise.resolve();
    expect(library.queryCards).toHaveBeenCalledWith({...filters,group_id:8,query:'Rider'});
  });
  it('discards old episode results when switching seasons rapidly', async () => {
    library.selected=card;
    let resolve!: (items:import('../models/channel').Channel[])=>void;
    spyOn(library,'queryEpisodes').and.returnValues(new Promise(r=>resolve=r),Promise.resolve([{id:20,episode_num:12}]));
    const old=library.selectSeason({id:10,number:1});
    await library.selectSeason({id:11,number:2});
    resolve([{id:1,episode_num:1}]); await old;
    expect(library.season?.number).toBe(2);
    expect(library.episodes.items).toEqual([{id:20,episode_num:12}]);
  });
  it('ignores delayed series preparation after another series is selected', async () => {
    let resolve!: ()=>void;
    spyOn(library,'prepare').and.returnValues(new Promise<void>(r=>resolve=r),Promise.resolve());
    spyOn(library,'querySeasons').and.resolveTo([]);
    const old=library.open({...card,native:false});
    const next={...card,id:2}; await library.open(next);
    resolve(); await old;
    expect(library.selected).toEqual(next);
    expect(library.querySeasons).toHaveBeenCalledTimes(1);
    expect(library.querySeasons).toHaveBeenCalledWith(next,1);
  });
});

describe('series favorites', () => {
  it('stores a series favorite without changing any episode', async () => {
    const library=new SeriesLibraryComponent();
    const card:SeriesCard={id:1,source_id:1,name:'Show',native:true,favorite:false};
    const save=spyOn(library,'saveFavorite').and.resolveTo();
    library.episodes.items=[{id:3,favorite:false}];
    await library.toggleFavorite(card);
    expect(save).toHaveBeenCalledWith(card,true);
    expect(card.favorite).toBeTrue();
    expect(library.episodes.items[0].favorite).toBeFalse();
    library.ngOnDestroy();
  });
  it('prevents duplicate toggles and keeps state on failure', async () => {
    const library=new SeriesLibraryComponent();
    const card:SeriesCard={id:1,source_id:1,name:'Show',native:true,favorite:false};
    let reject!: (error:unknown)=>void;
    const save=spyOn(library,'saveFavorite').and.returnValue(new Promise((_,r)=>reject=r));
    const pending=library.toggleFavorite(card); await library.toggleFavorite(card);
    expect(save).toHaveBeenCalledTimes(1);
    reject('failure'); await pending;
    expect(card.favorite).toBeFalse(); expect(library.favoriteError).not.toBe('');
    library.ngOnDestroy();
  });
});

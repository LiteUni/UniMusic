#ifndef SAPLING_NATIVE_VLIST_H_
#define SAPLING_NATIVE_VLIST_H_

#include <stdint.h>

#import <AppKit/AppKit.h>

#import "list_helpers.h"

@interface SaplingVirtualListView : NSView
@property(nonatomic, strong) NSLayoutConstraint *heightConstraint;
@property(nonatomic, assign) CGFloat totalHeight;
@property(nonatomic, assign) CGFloat rowHeight;
@property(nonatomic, assign) NSInteger startIndex;
@property(nonatomic, assign) CGFloat lastLaidOutWidth;
@property(nonatomic, strong) NSArray<NSView *> *activeSlots;
@property(nonatomic, strong) NSHashTable<NSView *> *knownSlots;
@property(nonatomic, strong) SaplingFluidHoverController *fluidHover;
@property(nonatomic, strong) SaplingReorderController *reorder;
@property(nonatomic, strong) SaplingScrollClipObserver *scrollObserver;
@property(nonatomic, assign) uint64_t hoverIndexHandler;
@property(nonatomic, assign) NSInteger reportedHoverIndex;
@property(nonatomic, assign) NSPoint lastWindowPoint;
@property(nonatomic, assign) BOOL activelyScrolling;
@property(nonatomic, assign) uint64_t scrollSettleDueNs;
@property(nonatomic, assign) uint64_t hoverDwellDueNs;
@property(nonatomic, assign) NSInteger pendingHoverIdx;
@property(nonatomic, strong) dispatch_source_t hoverDwellTimer;
@property(nonatomic, strong) dispatch_source_t scrollSettleTimer;
@property(nonatomic, strong) NSTrackingArea *tracking;

- (void)emitHoverIndex:(NSInteger)globalIdx;
- (void)updateHoverAtPoint:(NSPoint)pt snap:(BOOL)snap;
- (void)cancelHoverActionReveal;
- (void)handleScrollBoundsChanged;
- (CGRect)rectForGlobalIndex:(NSInteger)globalIdx;
@end

CGFloat SPLVirtualListEffectiveWidth(SaplingVirtualListView *vlist);

#endif  // SAPLING_NATIVE_VLIST_H_

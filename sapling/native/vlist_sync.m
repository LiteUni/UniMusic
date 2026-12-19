#import "vlist.h"

#include <math.h>

#import "motion.h"
#import "sapling_internal.h"

BOOL SPLViewInActivelyScrollingList(NSView *view) {
  for (NSView *cur = view.superview; cur != nil; cur = cur.superview) {
    if ([cur isKindOfClass:[SaplingVirtualListView class]]) {
      return ((SaplingVirtualListView *)cur).activelyScrolling;
    }
  }
  return NO;
}

BOOL SPLInternalConfigureStackHandlers(NSView *view, int32_t kind, uint64_t handler);

void SPLStackOnReorder(int64_t stackHandle, uint64_t handler) {
  id view = SPLGetHandle(stackHandle);
  if ([view isKindOfClass:[SaplingVirtualListView class]]) {
    SaplingVirtualListView *vlist = (SaplingVirtualListView *)view;
    vlist.reorder.reorderHandler = handler;
    [vlist.reorder resetImmediateWithRows:vlist.knownSlots];
  } else if ([view isKindOfClass:[NSView class]]) {
    SPLInternalConfigureStackHandlers((NSView *)view, 3, handler);
  }
}

int64_t SPLVListCreate(double hoverRadius, uint64_t hoverHandler) {
  SaplingVirtualListView *vlist = [[SaplingVirtualListView alloc] init];
  vlist.translatesAutoresizingMaskIntoConstraints = NO;
  vlist.wantsLayer = YES;
  vlist.layer.masksToBounds = NO;
  vlist.rowHeight = 56.0;
  vlist.reportedHoverIndex = -1;
  vlist.reorder = [[SaplingReorderController alloc] initWithHostView:vlist];
  vlist.fluidHover = [[SaplingFluidHoverController alloc] initWithHostView:vlist];
  __weak SaplingVirtualListView *weakList = vlist;
  vlist.scrollObserver = [[SaplingScrollClipObserver alloc] initWithHostView:vlist
                                                             onBoundsChanged:^{
                                                               [weakList handleScrollBoundsChanged];
                                                             }];
  vlist.knownSlots = [NSHashTable weakObjectsHashTable];
  vlist.activeSlots = @[];
  vlist.hoverIndexHandler = hoverHandler;
  if (hoverRadius >= 0.0) {
    [vlist.fluidHover enableWithCornerRadius:hoverRadius];
  }
  [vlist setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];
  [vlist setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow
                                  forOrientation:NSLayoutConstraintOrientationHorizontal];
  NSLayoutConstraint *hc = [vlist.heightAnchor constraintEqualToConstant:0.0];
  hc.active = YES;
  vlist.heightConstraint = hc;
  return SPLPutHandle(vlist);
}

void SPLVListSync(int64_t vlistHandle, double totalHeight, double rowHeight, int32_t startIndex,
                  const int64_t *slotHandles, int64_t count) {
  @autoreleasepool {
    id obj = SPLGetHandle(vlistHandle);
    if (![obj isKindOfClass:[SaplingVirtualListView class]]) {
      return;
    }
    SaplingVirtualListView *vlist = (SaplingVirtualListView *)obj;
    CGFloat targetH = fmax(0.0, totalHeight);
    CGFloat nextRowHeight = rowHeight > 0.0 ? rowHeight : 1.0;

    NSMutableArray<NSView *> *nextActive =
        [NSMutableArray arrayWithCapacity:(NSUInteger)(count > 0 ? count : 0)];
    NSHashTable<NSView *> *activeSet =
        [NSHashTable hashTableWithOptions:NSPointerFunctionsObjectPointerPersonality |
                                          NSPointerFunctionsOpaqueMemory];
    if (count > 0 && slotHandles != NULL) {
      for (int64_t i = 0; i < count; i++) {
        NSView *slot = SPLResolveView(slotHandles[i]);
        if (slot == nil) {
          continue;
        }
        [nextActive addObject:slot];
        [activeSet addObject:slot];
      }
    }

    BOOL geometryOrOrderChanged = (fabs(vlist.totalHeight - targetH) > 0.5) ||
                                  (fabs(vlist.rowHeight - nextRowHeight) > 0.5) ||
                                  (vlist.startIndex != startIndex) ||
                                  ![vlist.activeSlots isEqualToArray:nextActive];
    if (vlist.reorder.dragging && geometryOrOrderChanged) {
      [vlist.reorder resetImmediateWithRows:vlist.knownSlots];
    }

    for (NSUInteger i = 0; i < nextActive.count; i++) {
      NSView *slot = nextActive[i];
      if (slot.superview != vlist) {
        if (count > 0 && slotHandles != NULL) {
          for (int64_t j = 0; j < count; j++) {
            if (SPLResolveView(slotHandles[j]) == slot) {
              SPLViewSetSize(slotHandles[j], -1.0, -1.0);
              break;
            }
          }
        }
        slot.translatesAutoresizingMaskIntoConstraints = YES;
        slot.autoresizingMask = NSViewNotSizable;
        [vlist addSubview:slot];
        [vlist.knownSlots addObject:slot];
      }
    }

    if (fabs(vlist.totalHeight - targetH) > 0.5) {
      vlist.totalHeight = targetH;
      vlist.heightConstraint.constant = targetH;
    }
    vlist.rowHeight = nextRowHeight;
    vlist.startIndex = startIndex;

    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    for (NSView *known in vlist.knownSlots) {
      if (![activeSet containsObject:known] && !known.hidden) {
        known.hidden = YES;
      }
    }

    CGFloat w = SPLVirtualListEffectiveWidth(vlist);
    vlist.lastLaidOutWidth = w;
    BOOL listVisible = SPLViewEffectivelyVisible(vlist);
    NSRect visibleRect = listVisible ? vlist.visibleRect : NSZeroRect;
    for (NSUInteger k = 0; k < nextActive.count; k++) {
      NSView *slot = nextActive[k];
      NSInteger globalIdx = (NSInteger)startIndex + (NSInteger)k;
      CGRect targetFrame =
          NSMakeRect(0.0, (CGFloat)globalIdx * vlist.rowHeight, w, vlist.rowHeight);
      BOOL moved = !NSEqualRects(slot.frame, targetFrame);
      BOOL wasHidden = slot.hidden;
      if (moved) {
        slot.frame = targetFrame;
      }
      if (wasHidden) {
        slot.hidden = NO;
      }
      // Lay out moved/unhidden slots and rasterize visible ones before CA commits to avoid 1-frame
      // stale bitmaps
      if (listVisible && (moved || wasHidden)) {
        [slot layoutSubtreeIfNeeded];
        if (NSIntersectsRect(targetFrame, visibleRect)) {
          [slot displayIfNeeded];
        }
      }
    }
    [CATransaction commit];

    vlist.activeSlots = nextActive;
    if (nextActive.count == 0) {
      [vlist.fluidHover hideAnimated:NO];
      [vlist cancelHoverActionReveal];
      return;
    }
    BOOL syncedFromPointer = NO;
    if (vlist.fluidHover.pointerInside && vlist.window != nil && vlist.window.isVisible &&
        !vlist.reorder.dragging) {
      NSPoint winPt = vlist.window.mouseLocationOutsideOfEventStream;
      NSPoint pt = [vlist convertPoint:winPt fromView:nil];
      if (NSPointInRect(pt, vlist.visibleRect)) {
        [vlist updateHoverAtPoint:pt snap:YES];
        syncedFromPointer = YES;
      }
    }
    if (!syncedFromPointer &&
        vlist.fluidHover.litIndex >= (NSInteger)startIndex + (NSInteger)nextActive.count) {
      vlist.fluidHover.litIndex = (NSInteger)startIndex + (NSInteger)nextActive.count - 1;
      if (vlist.fluidHover.layer != nil && vlist.fluidHover.pointerInside) {
        [vlist.fluidHover snapToRect:[vlist rectForGlobalIndex:vlist.fluidHover.litIndex]];
      }
    }
  }
}

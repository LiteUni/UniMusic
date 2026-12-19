#import "vlist.h"

#include <math.h>
#include <stdio.h>
#include <time.h>

#import "motion.h"
#import "sapling_internal.h"

static void DisarmDispatchTimer(dispatch_source_t timer) {
  if (timer != nil) {
    dispatch_source_set_timer(timer, DISPATCH_TIME_FOREVER, DISPATCH_TIME_FOREVER, 0);
  }
}

static void CancelDispatchTimer(dispatch_source_t __strong *timerSlot) {
  if (*timerSlot != nil) {
    dispatch_source_cancel(*timerSlot);
    *timerSlot = nil;
  }
}

static dispatch_source_t EnsureMainDispatchTimer(dispatch_source_t __strong *timerSlot,
                                                 void (^handler)(void)) {
  if (*timerSlot == nil) {
    dispatch_source_t timer =
        dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue());
    dispatch_source_set_event_handler(timer, handler);
    dispatch_source_set_timer(timer, DISPATCH_TIME_FOREVER, DISPATCH_TIME_FOREVER, 0);
    dispatch_resume(timer);
    *timerSlot = timer;
  }
  return *timerSlot;
}

CGFloat SPLVirtualListEffectiveWidth(SaplingVirtualListView *vlist) {
  CGFloat w = NSWidth(vlist.bounds);
  if (w <= 1.0 && vlist.enclosingScrollView != nil) {
    w = NSWidth(vlist.enclosingScrollView.contentView.bounds);
  }
  if (w <= 1.0 && vlist.superview != nil) {
    w = NSWidth(vlist.superview.bounds);
  }
  return w > 1.0 ? w : 0.0;
}

@implementation SaplingVirtualListView
- (BOOL)isFlipped {
  return YES;
}

- (void)viewDidMoveToSuperview {
  [super viewDidMoveToSuperview];
  [self.scrollObserver attach];
}

- (void)dealloc {
  CancelDispatchTimer(&_hoverDwellTimer);
  CancelDispatchTimer(&_scrollSettleTimer);
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  [self.scrollObserver attach];
  if (self.window == nil) {
    [self.reorder resetImmediateWithRows:self.knownSlots];
    self.activelyScrolling = NO;
    self.pendingHoverIdx = -1;
    self.scrollSettleDueNs = UINT64_MAX;
    self.hoverDwellDueNs = UINT64_MAX;
    CancelDispatchTimer(&_hoverDwellTimer);
    CancelDispatchTimer(&_scrollSettleTimer);
  }
}

- (void)viewDidChangeEffectiveAppearance {
  [super viewDidChangeEffectiveAppearance];
  [self.fluidHover refreshColors];
}

- (void)emitHoverIndex:(NSInteger)globalIdx {
  if (self.reportedHoverIndex == globalIdx) {
    return;
  }
  self.reportedHoverIndex = globalIdx;
  if (self.hoverIndexHandler != 0) {
    char buf[32];
    snprintf(buf, sizeof(buf), "%ld", (long)globalIdx);
    SPLPostEvent(self.hoverIndexHandler, buf);
  }
}

- (NSInteger)globalIndexAtPoint:(NSPoint)pt {
  NSInteger count = (NSInteger)self.activeSlots.count;
  if (count == 0 || self.rowHeight <= 0.0) {
    return -1;
  }
  NSInteger raw = (NSInteger)floor(pt.y / self.rowHeight);
  NSInteger minIdx = self.startIndex;
  NSInteger maxIdx = self.startIndex + count - 1;
  return (NSInteger)SPLClamp((double)raw, (double)minIdx, (double)maxIdx);
}

- (CGRect)rectForGlobalIndex:(NSInteger)globalIdx {
  return CGRectMake(0.0, (CGFloat)globalIdx * self.rowHeight, SPLVirtualListEffectiveWidth(self),
                    self.rowHeight);
}

- (void)updateHoverAtPoint:(NSPoint)pt snap:(BOOL)snap {
  if (self.reorder.dragging) {
    return;
  }
  NSInteger globalIdx = [self globalIndexAtPoint:pt];
  if (globalIdx < 0) {
    [self.fluidHover hideAnimated:YES];
    return;
  }
  if (self.fluidHover.enabled) {
    BOOL changed = globalIdx != self.fluidHover.litIndex;
    [self.fluidHover updateToRect:[self rectForGlobalIndex:globalIdx]
                             snap:snap
                      itemChanged:changed];
  } else {
    self.fluidHover.pointerInside = YES;
  }
  self.fluidHover.litIndex = globalIdx;
}

- (void)cancelHoverActionReveal {
  self.hoverDwellDueNs = UINT64_MAX;
  self.pendingHoverIdx = -1;
  DisarmDispatchTimer(self.hoverDwellTimer);
  [self emitHoverIndex:-1];
}

- (void)scheduleHoverActionReveal:(NSInteger)targetIdx {
  if (self.reportedHoverIndex == targetIdx) {
    self.hoverDwellDueNs = UINT64_MAX;
    self.pendingHoverIdx = -1;
    DisarmDispatchTimer(self.hoverDwellTimer);
    return;
  }
  if (self.reportedHoverIndex >= 0) {
    [self emitHoverIndex:-1];
  }
  if (targetIdx < 0) {
    self.hoverDwellDueNs = UINT64_MAX;
    self.pendingHoverIdx = -1;
    DisarmDispatchTimer(self.hoverDwellTimer);
    return;
  }
  self.pendingHoverIdx = targetIdx;
  self.hoverDwellDueNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + (28ULL * NSEC_PER_MSEC);
  __weak SaplingVirtualListView *weakSelf = self;
  dispatch_source_t timer = EnsureMainDispatchTimer(&_hoverDwellTimer, ^{
    SaplingVirtualListView *strongSelf = weakSelf;
    if (strongSelf == nil) {
      return;
    }
    if (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + (2ULL * NSEC_PER_MSEC) <
        strongSelf.hoverDwellDueNs) {
      return;
    }
    NSInteger idx = strongSelf.pendingHoverIdx;
    strongSelf.pendingHoverIdx = -1;
    strongSelf.hoverDwellDueNs = UINT64_MAX;
    DisarmDispatchTimer(strongSelf.hoverDwellTimer);
    if (idx < 0 || !strongSelf.fluidHover.pointerInside || strongSelf.activelyScrolling ||
        strongSelf.reorder.dragging || strongSelf.fluidHover.litIndex != idx) {
      return;
    }
    [strongSelf emitHoverIndex:idx];
  });
  dispatch_source_set_timer(timer, dispatch_time(DISPATCH_TIME_NOW, 28LL * NSEC_PER_MSEC),
                            DISPATCH_TIME_FOREVER, 2LL * NSEC_PER_MSEC);
}

- (void)handleScrollBoundsChanged {
  if (self.window == nil || !self.window.isVisible || self.reorder.dragging) {
    return;
  }
  self.activelyScrolling = YES;
  self.scrollSettleDueNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + (90ULL * NSEC_PER_MSEC);
  // Suppress row action fades while scrolling past rows under a stationary cursor
  [self cancelHoverActionReveal];
  if (self.fluidHover.pointerInside) {
    NSPoint winPt = self.window.mouseLocationOutsideOfEventStream;
    self.lastWindowPoint = winPt;
    NSPoint pt = [self convertPoint:winPt fromView:nil];
    if (NSPointInRect(pt, self.visibleRect)) {
      [self updateHoverAtPoint:pt snap:YES];
    } else if (self.fluidHover.layer != nil && self.fluidHover.layer.opacity > 0.01F) {
      self.fluidHover.litIndex = -1;
      SPLAnimateLayerOpacity(self.fluidHover.layer, 0.0F, kSaplingMotionFastExit, YES,
                             @"fluidHoverOp");
    }
  }
  __weak SaplingVirtualListView *weakSelf = self;
  dispatch_source_t timer = EnsureMainDispatchTimer(&_scrollSettleTimer, ^{
    SaplingVirtualListView *strongSelf = weakSelf;
    if (strongSelf == nil) {
      return;
    }
    if (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + (5ULL * NSEC_PER_MSEC) <
        strongSelf.scrollSettleDueNs) {
      return;
    }
    strongSelf.scrollSettleDueNs = UINT64_MAX;
    DisarmDispatchTimer(strongSelf.scrollSettleTimer);
    strongSelf.activelyScrolling = NO;
    if (strongSelf.reorder.dragging || !strongSelf.fluidHover.pointerInside ||
        strongSelf.window == nil || !strongSelf.window.isVisible) {
      return;
    }
    NSPoint winPt = strongSelf.window.mouseLocationOutsideOfEventStream;
    strongSelf.lastWindowPoint = winPt;
    NSPoint pt = [strongSelf convertPoint:winPt fromView:nil];
    if (NSPointInRect(pt, strongSelf.visibleRect)) {
      [strongSelf updateHoverAtPoint:pt snap:YES];
      [strongSelf emitHoverIndex:strongSelf.fluidHover.litIndex];
    } else {
      [strongSelf.fluidHover hideAnimated:YES];
      [strongSelf cancelHoverActionReveal];
    }
  });
  dispatch_source_set_timer(timer, dispatch_time(DISPATCH_TIME_NOW, 90LL * NSEC_PER_MSEC),
                            DISPATCH_TIME_FOREVER, 5LL * NSEC_PER_MSEC);
}

- (void)layout {
  [super layout];
  CGFloat w = NSWidth(self.bounds);
  if (w > 1.0 && fabs(w - self.lastLaidOutWidth) > 0.5) {
    self.lastLaidOutWidth = w;
    for (NSUInteger k = 0; k < self.activeSlots.count; k++) {
      NSView *slot = self.activeSlots[k];
      NSInteger globalIdx = self.startIndex + (NSInteger)k;
      CGRect f = NSMakeRect(0.0, (CGFloat)globalIdx * self.rowHeight, w, self.rowHeight);
      if (!NSEqualRects(slot.frame, f)) {
        slot.frame = f;
      }
    }
    if (self.fluidHover.layer != nil && self.fluidHover.litIndex >= 0 && !self.reorder.dragging) {
      [self.fluidHover snapToRect:[self rectForGlobalIndex:self.fluidHover.litIndex]];
    }
  }
}

- (void)updateTrackingAreas {
  [super updateTrackingAreas];
  if (self.tracking != nil) {
    return;
  }
  self.tracking =
      [[NSTrackingArea alloc] initWithRect:NSZeroRect
                                   options:NSTrackingMouseEnteredAndExited | NSTrackingMouseMoved |
                                           NSTrackingActiveAlways | NSTrackingInVisibleRect
                                     owner:self
                                  userInfo:nil];
  [self addTrackingArea:self.tracking];
}

- (void)handlePointerHoverEvent:(NSEvent *)event {
  self.lastWindowPoint = event.locationInWindow;
  NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
  [self updateHoverAtPoint:pt snap:self.activelyScrolling];
  if (!self.activelyScrolling) {
    [self scheduleHoverActionReveal:self.fluidHover.litIndex];
  }
}

- (void)mouseEntered:(NSEvent *)event {
  [self handlePointerHoverEvent:event];
}

- (void)mouseMoved:(NSEvent *)event {
  [self handlePointerHoverEvent:event];
}

- (void)mouseExited:(NSEvent *)event {
  (void)event;
  [self.fluidHover hideAnimated:YES];
  [self cancelHoverActionReveal];
}

- (NSInteger)localSlotIndexAtPoint:(NSPoint)pt {
  NSArray<NSView *> *slots = self.activeSlots;
  for (NSUInteger i = 0; i < slots.count; i++) {
    NSRect frame = slots[i].frame;
    if (pt.y >= NSMinY(frame) - 2.0 && pt.y <= NSMaxY(frame) + 2.0) {
      return (NSInteger)i;
    }
  }
  return -1;
}

- (void)mouseDown:(NSEvent *)event {
  if (self.reorder.reorderHandler == 0) {
    [super mouseDown:event];
    return;
  }
  NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
  [self.reorder resetImmediateWithRows:self.knownSlots];
  [self.reorder beginAtPoint:pt rowIndex:[self localSlotIndexAtPoint:pt]];
}

- (void)mouseDragged:(NSEvent *)event {
  if (self.reorder.reorderHandler == 0) {
    [super mouseDragged:event];
    return;
  }
  NSArray<NSView *> *slots = self.activeSlots;
  NSInteger count = (NSInteger)slots.count;
  if (!self.reorder.dragging) {
    NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
    if (self.reorder.dragFromIndex >= 0 && self.reorder.dragFromIndex < count &&
        fabs(pt.y - self.reorder.dragStartY) > 4.0) {
      [self cancelHoverActionReveal];
    }
  }
  CGFloat minY = (CGFloat)self.startIndex * self.rowHeight;
  CGFloat maxY = minY + fmax(0.0, (CGFloat)(count - 1) * self.rowHeight);
  [self.reorder updateDragAtPoint:[self convertPoint:event.locationInWindow fromView:nil]
                             rows:slots
                             minY:minY
                             maxY:maxY
                          strideY:self.rowHeight
                          flipped:YES
                        hoverHide:self.fluidHover.layer];
}

- (void)mouseUp:(NSEvent *)event {
  if (self.reorder.reorderHandler == 0) {
    [super mouseUp:event];
    return;
  }
  [self.reorder endDragWithRows:self.activeSlots
                  resetIterable:self.knownSlots
                          event:event
               dispatchFallback:YES];
}
@end

#import "vlist.h"

#include <math.h>
#include <stdio.h>

#import "motion.h"
#import "sapling_internal.h"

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

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  [self.scrollObserver attach];
  if (self.window == nil) {
    [self.reorder resetImmediateWithRows:self.knownSlots];
    self.activelyScrolling = NO;
    self.scrollSettleToken++;
    self.hoverDwellToken++;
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
  self.hoverDwellToken++;
  [self emitHoverIndex:-1];
}

- (void)scheduleHoverActionReveal:(NSInteger)targetIdx {
  if (self.reportedHoverIndex == targetIdx) {
    self.hoverDwellToken++;
    return;
  }
  if (self.reportedHoverIndex >= 0) {
    [self emitHoverIndex:-1];
  }
  uint64_t tok = ++self.hoverDwellToken;
  if (targetIdx < 0) {
    return;
  }
  __weak SaplingVirtualListView *weakSelf = self;
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(28 * NSEC_PER_MSEC)),
                 dispatch_get_main_queue(), ^{
                   SaplingVirtualListView *strongSelf = weakSelf;
                   if (strongSelf == nil || strongSelf.hoverDwellToken != tok) {
                     return;
                   }
                   if (!strongSelf.fluidHover.pointerInside || strongSelf.activelyScrolling ||
                       strongSelf.reorder.dragging) {
                     return;
                   }
                   if (strongSelf.fluidHover.litIndex != targetIdx) {
                     return;
                   }
                   [strongSelf emitHoverIndex:targetIdx];
                 });
}

- (void)handleScrollBoundsChanged {
  if (self.window == nil || !self.window.isVisible || self.reorder.dragging) {
    return;
  }
  self.activelyScrolling = YES;
  uint64_t tok = ++self.scrollSettleToken;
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
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(90 * NSEC_PER_MSEC)),
                 dispatch_get_main_queue(), ^{
                   SaplingVirtualListView *strongSelf = weakSelf;
                   if (strongSelf == nil || strongSelf.scrollSettleToken != tok) {
                     return;
                   }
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
    [self removeTrackingArea:self.tracking];
  }
  self.tracking =
      [[NSTrackingArea alloc] initWithRect:self.bounds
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
